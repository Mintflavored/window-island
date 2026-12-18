using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.IO.Pipes;
using System.Runtime.InteropServices;
using System.Security.AccessControl;
using System.Security.Principal;
using System.ServiceProcess;
using System.Threading;
using System.Threading.Tasks;

internal sealed class FpsCollector : ServiceBase
{
    private const string PipeName = "WindowIsland.Fps.v1";
    private const int MaxTargets = 4;
    private readonly Dictionary<uint, Target> targets = new Dictionary<uint, Target>();
    private CancellationTokenSource stop;
    private Task listener;
    private IntPtr job;

    public FpsCollector() { ServiceName = "WindowIslandFps"; CanShutdown = true; }
    public static int Main(string[] args)
    {
        if (args.Length == 0) { ServiceBase.Run(new FpsCollector()); return 0; }
        try { return Configure(args[0]); }
        catch (Exception error) { Console.Error.WriteLine(error.Message); return 1; }
    }

    private static int Configure(string action)
    {
        const string name = "WindowIslandFps";
        bool exists = Array.Exists(ServiceController.GetServices(), service => service.ServiceName == name);
        using (var controller = new ServiceController(name))
        {
            if (exists && (action == "--stop" || action == "--remove"))
            {
                if (controller.Status != ServiceControllerStatus.Stopped)
                {
                    if (controller.Status != ServiceControllerStatus.StopPending) controller.Stop();
                    controller.WaitForStatus(ServiceControllerStatus.Stopped, TimeSpan.FromSeconds(15));
                }
                return action == "--remove" ? Sc("delete " + name) : 0;
            }
            if (action == "--stop" || action == "--remove") return 0;
            if (action != "--register") return 1;
            string path = typeof(FpsCollector).Assembly.Location;
            int result = Sc((exists ? "config " : "create ") + name
                + " binPath= \"\\\"" + path + "\\\"\" start= auto obj= \"NT AUTHORITY\\LocalService\""
                + " DisplayName= \"Window Island FPS\"");
            if (result != 0) return result;
            try
            {
                if (controller.Status != ServiceControllerStatus.Running)
                {
                    controller.Start();
                    controller.WaitForStatus(ServiceControllerStatus.Running, TimeSpan.FromSeconds(15));
                }
                return 0;
            }
            catch
            {
                if (!exists) Sc("delete " + name);
                throw;
            }
        }
    }

    private static int Sc(string arguments)
    {
        using (var process = Process.Start(new ProcessStartInfo(Path.Combine(Environment.SystemDirectory, "sc.exe"), arguments) {
            UseShellExecute = false, CreateNoWindow = true
        }))
        {
            process.WaitForExit();
            return process.ExitCode;
        }
    }

    protected override void OnStart(string[] args)
    {
        job = Native.CreateCollectorJob();
        stop = new CancellationTokenSource();
        listener = Task.Run(() => Serve(stop.Token));
    }

    protected override void OnShutdown() { OnStop(); }
    protected override void OnStop()
    {
        stop.Cancel();
        try { listener.Wait(4000); }
        finally { Native.CloseHandle(job); stop.Dispose(); }
    }

    private async Task Serve(CancellationToken token)
    {
        var acl = new PipeSecurity();
        acl.SetAccessRuleProtection(true, false);
        Allow(acl, WellKnownSidType.LocalServiceSid, PipeAccessRights.FullControl);
        Allow(acl, WellKnownSidType.LocalSystemSid, PipeAccessRights.FullControl);
        Allow(acl, WellKnownSidType.InteractiveSid, PipeAccessRights.ReadWrite | PipeAccessRights.Synchronize);
        acl.AddAccessRule(new PipeAccessRule(new SecurityIdentifier(WellKnownSidType.NetworkSid, null),
            PipeAccessRights.FullControl, AccessControlType.Deny));
        try
        {
            using (var pipe = new NamedPipeServerStream(PipeName, PipeDirection.InOut, 1,
                PipeTransmissionMode.Byte, PipeOptions.Asynchronous, 64, 64, acl))
            {
                var connection = pipe.WaitForConnectionAsync(token);
                while (!token.IsCancellationRequested)
                {
                    if (targets.Count > 0 && await Task.WhenAny(connection, Task.Delay(1000, token)) != connection)
                    {
                        Sweep();
                        continue;
                    }
                    await connection;
                    try { await ServeClient(pipe, token); }
                    catch (IOException) { }
                    catch (OperationCanceledException) { }
                    finally { pipe.Disconnect(); }
                    Sweep();
                    connection = pipe.WaitForConnectionAsync(token);
                }
            }
        }
        catch (OperationCanceledException) { }
        finally
        {
            foreach (var target in targets.Values) target.Dispose();
            targets.Clear();
        }
    }

    private static void Allow(PipeSecurity acl, WellKnownSidType sid, PipeAccessRights rights)
    {
        acl.AddAccessRule(new PipeAccessRule(new SecurityIdentifier(sid, null), rights, AccessControlType.Allow));
    }

    private async Task ServeClient(NamedPipeServerStream pipe, CancellationToken stopToken)
    {
        var request = new byte[4];
        using (var timeout = CancellationTokenSource.CreateLinkedTokenSource(stopToken))
        {
            timeout.CancelAfter(500);
            for (int offset = 0; offset < request.Length;)
            {
                int count = await pipe.ReadAsync(request, offset, request.Length - offset, timeout.Token);
                if (count == 0) return;
                offset += count;
            }
            uint targetPid = BitConverter.ToUInt32(request, 0), clientPid;
            double fps = -3; // Target is outside the client's Windows session.
            if (targetPid != 0 && Native.GetNamedPipeClientProcessId(pipe.SafePipeHandle.DangerousGetHandle(), out clientPid)
                && SameInteractiveSession(clientPid, targetPid))
            {
                Target target;
                if (!targets.TryGetValue(targetPid, out target) && targets.Count < MaxTargets)
                {
                    target = Target.Start(targetPid, job);
                    if (target != null) targets.Add(targetPid, target);
                }
                fps = target == null ? -2 : target.Read();
            }
            var reply = BitConverter.GetBytes(fps);
            await pipe.WriteAsync(reply, 0, reply.Length, timeout.Token);
            // Wait for acknowledgement so disconnect does not discard an unread reply.
            await pipe.ReadAsync(request, 0, 1, timeout.Token);
        }
    }

    private static bool SameInteractiveSession(uint clientPid, uint targetPid)
    {
        // The framework reads session IDs from the process snapshot. LocalService
        // need not open another user's process with PROCESS_QUERY_INFORMATION.
        int clientSession = -1, targetSession = -1;
        var processes = Process.GetProcesses();
        try
        {
            foreach (var process in processes)
            {
                if (process.Id == clientPid) clientSession = process.SessionId;
                if (process.Id == targetPid) targetSession = process.SessionId;
                if (clientSession >= 0 && targetSession >= 0) break;
            }
        }
        catch (InvalidOperationException) { return false; }
        catch (System.ComponentModel.Win32Exception) { return false; }
        finally { foreach (var process in processes) process.Dispose(); }
        return clientSession > 0 && clientSession == targetSession;
    }

    private void Sweep()
    {
        var expired = new List<uint>();
        foreach (var item in targets)
            if (item.Value.Expired) expired.Add(item.Key);
        foreach (var pid in expired)
        {
            targets[pid].Dispose();
            targets.Remove(pid);
        }
    }

    private sealed class Target : IDisposable
    {
        private readonly object sync = new object();
        private struct Timing
        {
            public int Count;
            public double Milliseconds;
        }
        private readonly Dictionary<string, Timing> chains = new Dictionary<string, Timing>();
        private readonly Process engine;
        private readonly string session;
        private readonly bool native;
        private readonly IntPtr job;
        private Target fallback;
        private bool fallbackTried;
        private readonly Stopwatch window = Stopwatch.StartNew();
        private readonly Stopwatch requested = Stopwatch.StartNew();
        private int pidColumn = -1, chainColumn = -1, frameColumn = -1;
        private double lastFps = -1;
        private double publishedAt = -10000;
        private readonly uint pid;
        private volatile bool accessDenied;
        private static string EnginePath { get { return Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "PresentMon-2.3.1-x64.exe"); } }

        private Target(Process process, string traceSession, uint processId, bool native, IntPtr job)
        { engine = process; session = traceSession; pid = processId; this.native = native; this.job = job; }

        internal static Target Start(uint pid, IntPtr job, bool native = false)
        {
            string session = "WindowIslandFps-" + Guid.NewGuid().ToString("N");
            string processId = pid.ToString(CultureInfo.InvariantCulture);
            string program = native ? Path.Combine(AppDomain.CurrentDomain.BaseDirectory, "window-island-dxgi-fps.exe") : EnginePath;
            string args = native ? processId : "--process_id " + processId + " --session_name " + session
                + " --terminate_on_proc_exit --exclude_dropped --no_console_stats --output_stdout --no_track_input --no_track_gpu";
            Process process = null;
            try
            {
                process = Process.Start(new ProcessStartInfo(program, args) {
                    WorkingDirectory = AppDomain.CurrentDomain.BaseDirectory,
                    UseShellExecute = false, CreateNoWindow = true,
                    RedirectStandardOutput = true, RedirectStandardError = true,
                    RedirectStandardInput = native
                });
                if (!Native.AssignProcessToJobObject(job, process.Handle))
                    throw new System.ComponentModel.Win32Exception();
                var target = new Target(process, session, pid, native, job);
                process.OutputDataReceived += target.OnLine;
                process.ErrorDataReceived += (sender, data) => {
                    if (data.Data != null && data.Data.IndexOf("access denied", StringComparison.OrdinalIgnoreCase) >= 0)
                        target.accessDenied = true;
                };
                process.BeginOutputReadLine();
                process.BeginErrorReadLine();
                if (native)
                {
                    process.StandardInput.BaseStream.WriteByte(1);
                    process.StandardInput.BaseStream.Flush();
                }
                return target;
            }
            catch (Exception error)
            {
                if (process != null)
                {
                    try { if (!process.HasExited) process.Kill(); } catch (InvalidOperationException) { }
                    process.Dispose();
                }
                if (error is IOException || error is System.ComponentModel.Win32Exception || error is InvalidOperationException)
                    return null;
                throw;
            }
        }

        private void OnLine(object sender, DataReceivedEventArgs args)
        {
            if (args.Data == null) return;
            string[] columns = args.Data.Split(',');
            if (args.Data.StartsWith("Application,ProcessID,SwapChainAddress,", StringComparison.Ordinal))
            {
                pidColumn = FromEnd(columns, "ProcessID");
                chainColumn = FromEnd(columns, "SwapChainAddress");
                frameColumn = FromEnd(columns, "MsBetweenDisplayChange");
                if (frameColumn < 0) frameColumn = FromEnd(columns, "DisplayedTime");
                if (frameColumn < 0) frameColumn = FromEnd(columns, "MsBetweenPresents");
                return;
            }
            if (pidColumn < 0 || chainColumn < 0 || frameColumn < 0 || columns.Length <= pidColumn
                || columns.Length <= chainColumn || columns.Length <= frameColumn) return;
            uint rowPid;
            double millis;
            if (!UInt32.TryParse(columns[columns.Length - 1 - pidColumn], out rowPid) || rowPid != pid
                || !Double.TryParse(columns[columns.Length - 1 - frameColumn], NumberStyles.Float,
                    CultureInfo.InvariantCulture, out millis) || !(millis >= 0.001 && millis <= 5000)) return;
            string chain = columns[columns.Length - 1 - chainColumn];
            lock (sync)
            {
                Timing timings;
                if (!chains.TryGetValue(chain, out timings))
                {
                    if (chains.Count >= 64) return;
                }
                if (timings.Count < 4096)
                {
                    timings.Count++;
                    timings.Milliseconds += millis;
                    chains[chain] = timings;
                }
            }
        }

        private static int FromEnd(string[] columns, string name)
        {
            int position = Array.IndexOf(columns, name);
            return position < 0 ? -1 : columns.Length - 1 - position;
        }

        internal bool Expired
        {
            get
            {
                // Retry a failed capture even if the user keeps the same window selected.
                return requested.ElapsedMilliseconds >= 4000
                    || (window.ElapsedMilliseconds >= 5000 && !accessDenied && engine.HasExited
                        && (fallback == null || fallback.engine.HasExited));
            }
        }

        internal double Read()
        {
            requested.Restart();
            double value = ReadCapture();
            if (value >= 0 || native) return value;
            if (!fallbackTried && window.ElapsedMilliseconds >= 2000)
            {
                fallbackTried = true;
                fallback = Start(pid, job, true);
            }
            if (fallback != null)
            {
                double direct = fallback.ReadCapture();
                if (direct >= 0) return direct;
                if (!fallback.engine.HasExited) return -1;
            }
            return value;
        }

        private double ReadCapture()
        {
            if (engine.HasExited) return accessDenied ? -4 : -2;
            lock (sync)
            {
                double now = window.Elapsed.TotalMilliseconds;
                if (now - publishedAt >= 700)
                {
                    var busiest = new Timing();
                    foreach (var chain in chains.Values)
                        if (chain.Count > busiest.Count) busiest = chain;
                    lastFps = busiest.Count > 0 ? busiest.Count * 1000.0 / busiest.Milliseconds : -1;
                    chains.Clear();
                    publishedAt = now;
                }
                return lastFps;
            }
        }

        public void Dispose()
        {
            if (fallback != null) fallback.Dispose();
            try
            {
                if (!engine.HasExited)
                {
                    if (native)
                    {
                        engine.StandardInput.Close();
                        if (!engine.WaitForExit(1500)) engine.Kill();
                        return;
                    }
                    engine.Kill();
                    engine.WaitForExit(700);
                    using (var cleanup = Process.Start(new ProcessStartInfo(EnginePath,
                        "--terminate_existing_session --session_name " + session) {
                        UseShellExecute = false, CreateNoWindow = true, WorkingDirectory = AppDomain.CurrentDomain.BaseDirectory
                    }))
                    {
                        if (!cleanup.WaitForExit(500)) cleanup.Kill();
                    }
                }
            }
            catch (InvalidOperationException) { }
            catch (System.ComponentModel.Win32Exception) { }
            catch (IOException) { }
            finally { engine.Dispose(); }
        }
    }

    private static class Native
    {
        [DllImport("kernel32.dll")] [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool GetNamedPipeClientProcessId(IntPtr pipe, out uint pid);
        [DllImport("kernel32.dll", SetLastError = true)]
        private static extern IntPtr CreateJobObjectW(IntPtr attributes, IntPtr name);
        [DllImport("kernel32.dll", SetLastError = true)] [return: MarshalAs(UnmanagedType.Bool)]
        private static extern bool SetInformationJobObject(IntPtr job, int infoClass, ref JobLimits limits, uint size);
        [DllImport("kernel32.dll", SetLastError = true)] [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool AssignProcessToJobObject(IntPtr job, IntPtr process);
        [DllImport("kernel32.dll")] [return: MarshalAs(UnmanagedType.Bool)]
        internal static extern bool CloseHandle(IntPtr handle);

        [StructLayout(LayoutKind.Sequential)]
        private struct BasicLimits
        {
            public long ProcessTime, JobTime;
            public uint Flags;
            public UIntPtr MinWorkingSet, MaxWorkingSet;
            public uint ActiveProcesses;
            public UIntPtr Affinity;
            public uint PriorityClass, SchedulingClass;
        }

        [StructLayout(LayoutKind.Sequential)]
        private struct JobLimits
        {
            public BasicLimits Basic;
            public ulong ReadOps, WriteOps, OtherOps, ReadBytes, WriteBytes, OtherBytes;
            public UIntPtr ProcessMemory, JobMemory, PeakProcessMemory, PeakJobMemory;
        }

        internal static IntPtr CreateCollectorJob()
        {
            IntPtr job = CreateJobObjectW(IntPtr.Zero, IntPtr.Zero);
            if (job == IntPtr.Zero) throw new System.ComponentModel.Win32Exception();
            var limits = new JobLimits();
            limits.Basic.Flags = 0x2000; // JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
            if (SetInformationJobObject(job, 9, ref limits, (uint)Marshal.SizeOf(typeof(JobLimits)))) return job;
            var error = new System.ComponentModel.Win32Exception();
            CloseHandle(job);
            throw error;
        }
    }
}
