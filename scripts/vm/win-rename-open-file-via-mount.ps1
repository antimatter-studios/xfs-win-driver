# scripts/vm/win-rename-open-file-via-mount.ps1 -- the matrix's rename under
# an open handle (#74).
#
# Mounts the volume writable and opens the file -Path twice. Then -From is
# renamed to -To: through the first of those handles when -From is the file
# itself, and through a handle of its own when it is a directory above the
# file. After that the file is read and queried through both handles, and
# deleted through the first. Nobody closes and reopens it: a handle belongs
# to the file, not to the name it was opened by.
#
# Three things keep a pass from meaning less than it says:
#
#   NTFS     the same calls are made first on a copy in a temporary directory
#            on this machine's own disk, and every check has to hold there.
#   before   both handles read the file before the rename, so a failure after
#            it is the rename's.
#   refusal  a file system may refuse to rename a directory while a file below
#            it is open. Then the handles must still work where they are, and
#            the same rename has to succeed once they are closed: otherwise it
#            was refused for another reason.
#
# The mount lifecycle is the harness's Invoke-WithMount, from -HarnessRoot.

param(
    [Parameter(Mandatory=$true)] [string]$HarnessRoot,
    [Parameter(Mandatory=$true)] [string]$BinaryCmd,
    [Parameter(Mandatory=$true)] [string]$ReadyLine,
    [Parameter(Mandatory=$true)] [string]$Drive,
    [Parameter(Mandatory=$true)] [string]$Path,
    [Parameter(Mandatory=$true)] [string]$From,
    [Parameter(Mandatory=$true)] [string]$To
)

. (Join-Path $HarnessRoot 'scripts\vm\_lib.ps1')

# Errors are read in C#, because PowerShell can make calls of its own before a
# script could.
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Security.Cryptography;

namespace XfsMatrix {
    public static class OpenFile {
        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
        static extern IntPtr CreateFileW(string name, uint access, uint share, IntPtr security,
            uint disposition, uint flags, IntPtr template);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool CloseHandle(IntPtr handle);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool ReadFile(IntPtr handle, byte[] buffer, uint wanted, out uint got, IntPtr overlapped);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool SetFilePointerEx(IntPtr handle, long distance, IntPtr position, uint method);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool GetFileSizeEx(IntPtr handle, out long size);
        [DllImport("kernel32.dll", SetLastError = true)]
        static extern bool SetFileInformationByHandle(IntPtr handle, int what, IntPtr info, uint size);

        // To read and to delete (which a rename needs too), shared with
        // everything. FILE_FLAG_BACKUP_SEMANTICS lets it open a directory.
        public static IntPtr Open(string path) {
            const uint GENERIC_READ = 0x80000000, DELETE = 0x00010000;
            IntPtr handle = CreateFileW(path, GENERIC_READ | DELETE, 7, IntPtr.Zero, 3, 0x02000000, IntPtr.Zero);
            if (handle == new IntPtr(-1)) {
                throw new Exception("cannot open " + path + ": error " + Marshal.GetLastWin32Error());
            }
            return handle;
        }

        public static void Close(IntPtr handle) { CloseHandle(handle); }

        // The whole file, as text to compare.
        public static string Read(IntPtr handle) {
            if (!SetFilePointerEx(handle, 0, IntPtr.Zero, 0)) return "error " + Marshal.GetLastWin32Error();
            byte[] buffer = new byte[65536];
            long total = 0;
            using (SHA256 sha = SHA256.Create()) {
                while (true) {
                    uint got;
                    if (!ReadFile(handle, buffer, (uint)buffer.Length, out got, IntPtr.Zero)) {
                        int error = Marshal.GetLastWin32Error();
                        if (error != 38) return "error " + error; // ERROR_HANDLE_EOF
                        got = 0;
                    }
                    if (got == 0) break;
                    sha.TransformBlock(buffer, 0, (int)got, null, 0);
                    total += got;
                }
                sha.TransformFinalBlock(buffer, 0, 0);
                return total + " bytes, SHA-256 " + BitConverter.ToString(sha.Hash).Replace("-", "");
            }
        }

        public static string Size(IntPtr handle) {
            long size;
            return GetFileSizeEx(handle, out size) ? size + " bytes" : "error " + Marshal.GetLastWin32Error();
        }

        // 0 when it worked, and otherwise the Win32 error.
        public static int Rename(IntPtr handle, string to) {
            // FILE_RENAME_INFO: flags, root directory, name length, name.
            int nameAt = 2 * IntPtr.Size + 4;
            byte[] name = System.Text.Encoding.Unicode.GetBytes(to);
            byte[] info = new byte[nameAt + name.Length + 8];
            BitConverter.GetBytes(name.Length).CopyTo(info, 2 * IntPtr.Size);
            name.CopyTo(info, nameAt);
            return Set(handle, 3, info); // FileRenameInfo
        }

        public static int Delete(IntPtr handle) {
            return Set(handle, 4, new byte[] { 1 }); // FileDispositionInfo
        }

        static int Set(IntPtr handle, int what, byte[] info) {
            IntPtr memory = Marshal.AllocHGlobal(info.Length);
            try {
                Marshal.Copy(info, 0, memory, info.Length);
                return SetFileInformationByHandle(handle, what, memory, (uint)info.Length)
                    ? 0 : Marshal.GetLastWin32Error();
            } finally {
                Marshal.FreeHGlobal(memory);
            }
        }
    }
}
'@

# Makes the calls below $Root and returns what did not hold, one line each,
# and nothing when everything did. $Log gets what was seen.
function Get-RenameProblems {
    param([string]$Root, [System.Collections.Generic.List[string]]$Log)
    $native = [XfsMatrix.OpenFile]
    $file = $Root + $Path.Replace('/', '\')
    $old = $Root + $From.Replace('/', '\')
    $new = $Root + $To.Replace('/', '\')
    $isFile = $Path -ceq $From
    $problems = @()
    $first = $second = $directory = [IntPtr]::Zero
    try {
        $first = $native::Open($file)
        $second = $native::Open($file)
        $content = $native::Read($first)
        $size = $native::Size($first)
        if ($content -notmatch '^[1-9]\d* bytes, ' -or $native::Read($second) -cne $content) {
            throw "$file cannot be read before the rename: $content"
        }

        if ($isFile) {
            $code = $native::Rename($first, $new)
        } else {
            $directory = $native::Open($old)
            $code = $native::Rename($directory, $new)
            $native::Close($directory)
            $directory = [IntPtr]::Zero
        }
        $Log.Add("rename $old -> ${new}: error $code")
        $there = $file
        if ($code -eq 0) {
            $there = $new + $file.Substring($old.Length)
        } elseif ($isFile) {
            return "the rename of the open file failed: error $code"
        }
        if (-not (Test-Path -LiteralPath $there)) { $problems += "$there is missing after the rename" }
        if ($code -eq 0 -and (Test-Path -LiteralPath $old)) { $problems += "$old is still there after the rename" }

        # Longer than the second WinFsp may answer a query from its cache.
        Start-Sleep -Milliseconds 1500
        foreach ($handle in @(@('first', $first), @('second', $second))) {
            $sizeNow = $native::Size($handle[1])
            $contentNow = $native::Read($handle[1])
            $Log.Add("$($handle[0]) handle: size $sizeNow, content $contentNow")
            if ($sizeNow -cne $size) { $problems += "query through the $($handle[0]) handle: $sizeNow, not $size" }
            if ($contentNow -cne $content) { $problems += "read through the $($handle[0]) handle: $contentNow, not $content" }
        }

        # The file goes when its last handle is closed.
        $native::Close($second)
        $second = [IntPtr]::Zero
        $deleted = $native::Delete($first)
        $native::Close($first)
        $first = [IntPtr]::Zero
        $Log.Add("delete through the first handle: error $deleted")
        if ($deleted -ne 0) { $problems += "delete through the first handle: error $deleted" }
        for ($i = 0; $i -lt 20 -and (Test-Path -LiteralPath $there); $i++) { Start-Sleep -Milliseconds 250 }
        if (Test-Path -LiteralPath $there) { $problems += "$there is still there after the delete" }

        if ($code -ne 0) {
            $directory = $native::Open($old)
            $again = $native::Rename($directory, $new)
            $Log.Add("the same rename with the file closed: error $again")
            if ($again -ne 0) { $problems += "$old cannot be renamed with the file closed either: error $again, and $code before" }
        }
    } finally {
        foreach ($handle in $first, $second, $directory) {
            if ($handle -ne [IntPtr]::Zero) { $native::Close($handle) }
        }
    }
    return $problems
}

$op = {
    param($DriveLetter)
    $mount = "${DriveLetter}:"
    $log = New-Object 'System.Collections.Generic.List[string]'

    # The same calls on NTFS, on a copy of what is renamed.
    $scratch = Join-Path $env:TEMP "xfs-rename-open-$([Guid]::NewGuid())"
    New-Item -ItemType Directory -Path $scratch | Out-Null
    try {
        Copy-Item -LiteralPath ($mount + $From.Replace('/', '\')) -Destination ($scratch + $From.Replace('/', '\')) -Recurse
        $problems = @(Get-RenameProblems -Root $scratch -Log $log)
    } finally {
        Remove-Item -LiteralPath $scratch -Recurse -Force
    }
    $log | ForEach-Object { Write-Output "NTFS: $_" }
    if ($problems.Count -gt 0) { throw "NTFS: this test expects the wrong thing: $($problems -join '; ')" }

    $log.Clear()
    $problems = @(Get-RenameProblems -Root $mount -Log $log)
    $log | ForEach-Object { Write-Output "mount: $_" }
    if ($problems.Count -gt 0) { throw "a handle open across the rename does not follow its file: $($problems -join '; ')" }
}.GetNewClosure()
Invoke-WithMount -BinaryCmd $BinaryCmd -ReadyLine $ReadyLine -Drive $Drive -ScriptBlock $op
