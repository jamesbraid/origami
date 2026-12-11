using System.Runtime.InteropServices;

using Origami.Logic;

namespace Origami.App;

/// <summary>Real OS input and window focus for the self-tests.</summary>
internal static class Win
{
    [StructLayout(LayoutKind.Explicit, Size = 40)]
    struct INPUT
    {
        [FieldOffset(0)] public uint type;
        // MOUSEINPUT at 8 (dx, dy, mouseData, flags); KEYBDINPUT at 8 (wVk|wScan<<16, flags).
        [FieldOffset(8)] public int a;
        [FieldOffset(12)] public int b;
        [FieldOffset(16)] public uint c;
        [FieldOffset(20)] public uint d;
    }
    [DllImport("user32", SetLastError = true)] static extern uint SendInput(uint n, INPUT[] inputs, int size);
    [DllImport("user32")] static extern int GetSystemMetrics(int i);
    [DllImport("user32")] static extern bool SetForegroundWindow(IntPtr h);
    [DllImport("user32")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("kernel32")] static extern uint GetCurrentThreadId();
    [DllImport("user32")] static extern bool AttachThreadInput(uint a, uint b, bool attach);
    [DllImport("user32")] static extern bool PostMessage(IntPtr h, uint msg, UIntPtr w, IntPtr l);
    [DllImport("user32")] static extern bool BringWindowToTop(IntPtr h);
    [DllImport("user32")] static extern bool ShowWindow(IntPtr h, int cmd);
    [DllImport("user32")] static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
    [DllImport("user32")] static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);

    [StructLayout(LayoutKind.Sequential)] struct CURSORINFO { public int cbSize, flags; public IntPtr hCursor; public int x, y; }
    [DllImport("user32")] static extern bool GetCursorInfo(ref CURSORINFO c);
    [DllImport("user32")] static extern bool GetClipCursor(out Win32.RECT r);

    [DllImport("user32")] static extern IntPtr GetCapture();
    public static IntPtr CaptureOwner() => GetCapture();
    public static bool CursorHidden() { var c = new CURSORINFO { cbSize = Marshal.SizeOf<CURSORINFO>() }; GetCursorInfo(ref c); return (c.flags & 1) == 0; }
    /// <summary>True when the cursor is confined to less than the screen.</summary>
    public static bool ClipIsSmall() { GetClipCursor(out var r); return r.Right - r.Left < GetSystemMetrics(0) || r.Bottom - r.Top < GetSystemMetrics(1); }

    public static IntPtr ForegroundHandle() => GetForegroundWindow();

    [DllImport("user32", CharSet = CharSet.Unicode)] static extern int GetClassName(IntPtr h, System.Text.StringBuilder s, int n);
    [DllImport("user32", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, System.Text.StringBuilder s, int n);
    [DllImport("user32")] static extern bool IsWindowVisible(IntPtr h);
    /// <summary>Names a window's process, class and title; the self-test reports it only when a check fails.</summary>
    public static string Describe(IntPtr h)
    {
        if (h == IntPtr.Zero) return "none";
        var cls = new System.Text.StringBuilder(80); var title = new System.Text.StringBuilder(80);
        GetClassName(h, cls, cls.Capacity); GetWindowText(h, title, title.Capacity);
        GetWindowThreadProcessId(h, out var pid);
        string proc;
        try { using var p = System.Diagnostics.Process.GetProcessById((int)pid); proc = p.ProcessName; } catch { proc = "?"; }
        return $"0x{h.ToInt64():x} {proc}[{pid}] {cls} '{title}' visible={IsWindowVisible(h)}";
    }

    public static bool IsForeground(IntPtr h) => GetForegroundWindow() == h;

    /// <summary>Closes a window as the close button does; Window.Close() skips AppWindow.Closing, so a quit prompt would never show.</summary>
    public static void RequestClose(IntPtr h) => PostMessage(h, 0x0010, UIntPtr.Zero, IntPtr.Zero);

    public static void Foreground(IntPtr h)
    {
        // Windows refuses this unless the caller got the last input: an Alt tap counts. Retry; the step's console steals it back.
        for (int i = 0; i < 5 && !IsForeground(h); i++)
        {
            Retake(h);
            System.Threading.Thread.Sleep(150);
        }
    }

    static void Retake(IntPtr h)
    {
        keybd_event(0x12, 0, 0, UIntPtr.Zero); keybd_event(0x12, 0, 2, UIntPtr.Zero);
        SetWindowPos(h, new IntPtr(-1), 0, 0, 0, 0, 0x0001 | 0x0002 | 0x0040); // TOPMOST, NOSIZE|NOMOVE|SHOWWINDOW
        ForegroundOnce(h);
    }

    /// <summary>The last HoldForeground's retake count and where each break in the hold went.</summary>
    public static int Retakes;
    public static string Trace = "";

    /// <summary>Self-test only: true once the window held the foreground for settleMs, retaking it at most four times.</summary>
    public static async System.Threading.Tasks.Task<bool> HoldForeground(IntPtr h, int settleMs)
    {
        Retakes = 0; Trace = "";
        var clock = System.Diagnostics.Stopwatch.StartNew();
        long since = -1;
        while (clock.ElapsedMilliseconds < 8000)
        {
            var retook = false;
            if (IsForeground(h))
            {
                if (since < 0) since = clock.ElapsedMilliseconds;
                if (clock.ElapsedMilliseconds - since >= settleMs) return true;
            }
            else
            {
                if (since >= 0) Trace += $"+{clock.ElapsedMilliseconds}ms lost to 0x{GetForegroundWindow().ToInt64():x}; ";
                since = -1;
                if (Retakes == 4) return false;
                Retakes++; retook = true;
                Retake(h);
            }
            await System.Threading.Tasks.Task.Delay(retook ? 150 : 50);
        }
        return false;
    }

    static void ForegroundOnce(IntPtr h)
    {
        var fg = GetForegroundWindow();
        var fgThread = GetWindowThreadProcessId(fg, out _);
        var me = GetCurrentThreadId();
        if (fgThread != me) AttachThreadInput(me, fgThread, true);
        ShowWindow(h, 9); // SW_RESTORE
        BringWindowToTop(h);
        SetForegroundWindow(h);
        if (fgThread != me) AttachThreadInput(me, fgThread, false);
    }

    /// <summary>Events SendInput refused, and the last error; a locked or disconnected session refuses them all.</summary>
    internal static uint Rejected;
    internal static int LastSendError;

    static uint Send(INPUT i)
    {
        var n = SendInput(1, new[] { i }, Marshal.SizeOf<INPUT>());
        if (n != 1) { Rejected++; LastSendError = Marshal.GetLastWin32Error(); }
        return n;
    }

    [DllImport("user32")] static extern bool GetCursorPos(out Win32.POINT p);
    [DllImport("user32")] static extern bool GetWindowRect(IntPtr h, out Win32.RECT r);
    [DllImport("user32")] static extern IntPtr WindowFromPoint(Win32.POINT p);
    [DllImport("user32")] static extern IntPtr GetAncestor(IntPtr h, uint flags);

    static bool OursRoot(IntPtr h)
    {
        var root = h == IntPtr.Zero ? h : GetAncestor(h, 2); // GA_ROOT
        if (root == IntPtr.Zero) return false;
        GetWindowThreadProcessId(root, out var pid);
        return pid == Environment.ProcessId;
    }

    public static bool FrontIsOurs() => OursRoot(GetForegroundWindow());

    /// <summary>Moves the pointer over the window's middle, quadrants and the extra points, and reports what the desktop did and what is under them.</summary>
    public static async System.Threading.Tasks.Task<InputProbe> Probe(IntPtr h, IEnumerable<(int X, int Y)> extra)
    {
        GetWindowRect(h, out var r);
        int w = r.Right - r.Left, ht = r.Bottom - r.Top;
        var points = new List<(int X, int Y)> { (r.Left + w / 2, r.Top + ht / 2), (r.Left + w / 4, r.Top + ht / 4), (r.Left + 3 * w / 4, r.Top + ht / 4),
            (r.Left + w / 4, r.Top + 3 * ht / 4), (r.Left + 3 * w / 4, r.Top + 3 * ht / 4) };
        points.AddRange(extra);
        bool accepted = true, moved = true, ours = true;
        var covering = "";
        var err = 0;
        foreach (var (x, y) in points)
        {
            if (MouseAbs(x, y) != 1) { accepted = false; err = LastSendError; }
            await System.Threading.Tasks.Task.Delay(60);
            GetCursorPos(out var c);
            if (Math.Abs(c.X - x) > 3 || Math.Abs(c.Y - y) > 3) moved = false;
            var under = WindowFromPoint(new Win32.POINT { X = x, Y = y });
            if (!OursRoot(under) && ours) { ours = false; covering = $"at ({x},{y}) {Describe(under == IntPtr.Zero ? under : GetAncestor(under, 2))}"; }
        }
        var front = GetForegroundWindow();
        return new InputProbe(accepted, err, moved, OursRoot(front), Describe(front), ours, covering);
    }

    public static void Scan(int scan, bool extended, bool down)
    {
        uint flags = 0x0008 | (extended ? 1u : 0u) | (down ? 0u : 2u);
        Send(new INPUT { type = 1, a = scan << 16, b = (int)flags });
    }

    public static uint MouseAbs(int x, int y)
    {
        int w = GetSystemMetrics(0), h = GetSystemMetrics(1);
        return Send(new INPUT { type = 0, a = (int)((long)x * 65535 / (w - 1)), b = (int)((long)y * 65535 / (h - 1)), d = 0x8001 });
    }

    public static void MouseRel(int dx, int dy) => Send(new INPUT { type = 0, a = dx, b = dy, d = 0x0001 });
    public static void MouseButton(bool down) => Send(new INPUT { type = 0, d = down ? 0x0002u : 0x0004u });
}
