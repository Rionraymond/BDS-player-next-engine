$ErrorActionPreference = 'Stop'
$root = Join-Path $PSScriptRoot 'dist'
if (-not (Test-Path -LiteralPath (Join-Path $root 'player.html'))) {
    Write-Error 'dist/player.html was not found. Extract the complete package before starting.'
    exit 1
}
$listener = [System.Net.Sockets.TcpListener]::new([System.Net.IPAddress]::Loopback, 5173)
try {
    $listener.Start()
    Write-Host 'BDS Player is running at http://127.0.0.1:5173/player.html'
    Write-Host 'Press Ctrl+C in this window to stop the local server.'
    while ($true) {
        $client = $listener.AcceptTcpClient()
        $reader = $null
        try {
            $stream = $client.GetStream()
            $reader = [System.IO.StreamReader]::new($stream, [System.Text.Encoding]::ASCII, $false, 4096, $true)
            $requestLine = $reader.ReadLine()
            while ($null -ne ($line = $reader.ReadLine()) -and $line.Length -gt 0) { }
            $parts = @()
            if ($requestLine) { $parts = $requestLine.Split(' ') }
            $status = '200 OK'
            $relative = 'index.html'
            if ($parts.Count -ge 2) {
                try { $path = [Uri]::UnescapeDataString(([Uri]('http://localhost' + $parts[1])).AbsolutePath).TrimStart('/') } catch { $path = '' }
                if ([string]::IsNullOrWhiteSpace($path)) { $path = 'index.html' }
                if ($path -match '(^|[\\/])\.\.([\\/]|$)' -or [System.IO.Path]::IsPathRooted($path)) { $status = '400 Bad Request'; $path = '' }
                $relative = $path
            }
            $file = if ($relative) { [System.IO.Path]::GetFullPath((Join-Path $root $relative)) } else { '' }
            $rootFull = [System.IO.Path]::GetFullPath($root) + [System.IO.Path]::DirectorySeparatorChar
            if ($status.StartsWith('2') -and (-not $file.StartsWith($rootFull, [System.StringComparison]::OrdinalIgnoreCase))) { $status = '403 Forbidden' }
            if ($status.StartsWith('2') -and (Test-Path -LiteralPath $file -PathType Leaf)) {
                $bytes = [System.IO.File]::ReadAllBytes($file)
                $ext = [System.IO.Path]::GetExtension($file).ToLowerInvariant()
                $mime = switch ($ext) {
                    '.html' { 'text/html; charset=utf-8' }
                    '.js' { 'text/javascript; charset=utf-8' }
                    '.css' { 'text/css; charset=utf-8' }
                    '.wasm' { 'application/wasm' }
                    '.json' { 'application/json' }
                    '.svg' { 'image/svg+xml' }
                    '.png' { 'image/png' }
                    '.jpg' { 'image/jpeg' }
                    '.jpeg' { 'image/jpeg' }
                    '.ico' { 'image/x-icon' }
                    '.woff' { 'font/woff' }
                    '.woff2' { 'font/woff2' }
                    '.mp3' { 'audio/mpeg' }
                    default { 'application/octet-stream' }
                }
            } else {
                if ($status.StartsWith('2')) { $status = '404 Not Found' }
                $bytes = [System.Text.Encoding]::UTF8.GetBytes('Not found')
                $mime = 'text/plain; charset=utf-8'
            }
            $crlf = [string][char]13 + [char]10
            $head = 'HTTP/1.1 ' + $status + $crlf + 'Content-Type: ' + $mime + $crlf + 'Content-Length: ' + $bytes.Length + $crlf + 'Connection: close' + $crlf + 'X-Content-Type-Options: nosniff' + $crlf + $crlf
            $headerBytes = [System.Text.Encoding]::ASCII.GetBytes($head)
            $stream.Write($headerBytes, 0, $headerBytes.Length)
            if ($parts.Count -gt 0 -and $parts[0] -ne 'HEAD') { $stream.Write($bytes, 0, $bytes.Length) }
            $stream.Flush()
        } catch {
            Write-Warning $_.Exception.Message
        } finally {
            if ($reader) { $reader.Dispose() }
            $client.Close()
        }
    }
} finally {
    $listener.Stop()
}
