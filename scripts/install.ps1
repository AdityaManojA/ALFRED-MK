# Installs Alfred on Windows, for this user only:
#
#   irm https://github.com/AdityaManojA/ALFRED-MK/releases/latest/download/install.ps1 | iex
#
# Fetches the newest release, checks its SHA-256 and installs it into %LOCALAPPDATA%\Programs\Alfred with a
# Start menu entry. ALFRED_RELEASE_URL=<address> takes the files from another place, for tests.

# A function called on the last line: a download that was cut off runs nothing.
function Install-Alfred {
    $ErrorActionPreference = 'Stop'
    $ProgressPreference = 'SilentlyContinue' # the bar makes Windows PowerShell many times slower
    [Net.ServicePointManager]::SecurityProtocol = [Net.ServicePointManager]::SecurityProtocol -bor [Net.SecurityProtocolType]::Tls12

    $base = $env:ALFRED_RELEASE_URL
    if (-not $base) { $base = 'https://github.com/AdityaManojA/ALFRED-MK/releases/latest/download' }
    $file = 'alfred-windows-x86_64.zip'
    $programs = Join-Path $env:LOCALAPPDATA 'Programs'
    $dest = Join-Path $programs 'Alfred'
    if ((Test-Path $dest) -and -not (Test-Path (Join-Path $dest 'models\alfred.onnx'))) {
        throw "Refusing to replace ${dest}: it is not an installed Alfred."
    }

    # Beside the destination, so that the last step is a rename.
    $stage = Join-Path $programs ('.alfred-install-' + [Guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force -Path $stage | Out-Null
    try {
        Write-Host "Fetching $file ..."
        $sums = Join-Path $stage 'SHA256SUMS'
        $zip = Join-Path $stage $file
        Invoke-WebRequest -UseBasicParsing -Uri "$base/SHA256SUMS" -OutFile $sums
        Invoke-WebRequest -UseBasicParsing -Uri "$base/$file" -OutFile $zip
        $want = Get-Content $sums | ForEach-Object {
            $hash, $name = $_ -split '\s+\*?', 2
            if ($name -eq $file) { $hash }
        } | Select-Object -First 1
        if ($want -notmatch '^[0-9a-fA-F]{64}$') { throw "The release has no SHA-256 for $file. Nothing was installed." }
        if ((Get-FileHash -Algorithm SHA256 $zip).Hash -ne $want) {
            throw "The SHA-256 of $file is wrong: the download is damaged or changed. Nothing was installed."
        }

        Expand-Archive -Path $zip -DestinationPath $stage
        $new = Join-Path $stage 'alfred'
        if (-not (Test-Path (Join-Path $new 'alfred.exe'))) { throw "$file does not hold alfred.exe. Nothing was installed." }
        # Settings and memory stay out of the folder that the next install replaces.
        $data = Join-Path $env:USERPROFILE '.alfred\data'
        New-Item -ItemType Directory -Force -Path $data | Out-Null
        [IO.File]::WriteAllText((Join-Path $new 'data_root.txt'), $data) # UTF-8 without a mark at the start

        if (Test-Path $dest) {
            try { Move-Item $dest (Join-Path $stage 'old') }
            catch { throw 'The installed Alfred is in use. Quit it from its tray icon, close programs that it opened, then run this again. Nothing was changed.' }
        }
        try { Move-Item $new $dest }
        catch {
            $old = Join-Path $stage 'old'
            if (Test-Path $old) { Move-Item $old $dest }
            throw
        }

        $link = Join-Path ([Environment]::GetFolderPath('Programs')) 'Alfred.lnk'
        $shortcut = (New-Object -ComObject WScript.Shell).CreateShortcut($link)
        $shortcut.TargetPath = Join-Path $dest 'alfred.exe'
        # Not $dest: programs that Alfred opens inherit it, and Windows would not let the next install rename it.
        $shortcut.WorkingDirectory = $env:USERPROFILE
        $shortcut.IconLocation = Join-Path $dest 'config\alfred.ico'
        $shortcut.Save()
        Write-Host "Installed $dest. Start Alfred from the Start menu."
    }
    finally {
        Remove-Item -Recurse -Force $stage -ErrorAction SilentlyContinue
    }
}
Install-Alfred
