$ErrorActionPreference='Stop'
[Console]::InputEncoding=[System.Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false)
try {
 $inputText=[Console]::In.ReadToEnd()
 if($inputText.Length -gt 65536){exit 0}
 $exe=Join-Path $env:LOCALAPPDATA 'WindowIsland\window-island.exe'
 $info=[System.Diagnostics.ProcessStartInfo]::new()
 $info.FileName=$exe; $info.Arguments='--claude-hook'; $info.UseShellExecute=$false; $info.CreateNoWindow=$true
 $info.RedirectStandardInput=$true; $info.RedirectStandardOutput=$true; $info.RedirectStandardError=$true
 $process=[System.Diagnostics.Process]::new(); $process.StartInfo=$info
 if(-not $process.Start()){exit 0}
 $bytes=[System.Text.Encoding]::UTF8.GetBytes($inputText)
 $process.StandardInput.BaseStream.Write($bytes,0,$bytes.Length); $process.StandardInput.Close()
 $result=$process.StandardOutput.ReadToEnd()
 if(-not $process.WaitForExit(60000)){try{$process.Kill()}catch{};exit 0}
 if($process.ExitCode -eq 0 -and $result.Length -le 65536 -and -not [string]::IsNullOrWhiteSpace($result)) {
  [Console]::Out.Write($result)
 }
} catch { exit 0 }
