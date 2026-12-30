# Loaded into every job windows_pass.py runs on the Windows desktop: finds and presses Telescope's controls through UI
# Automation and watches its windows from a background thread.
$ErrorActionPreference = "Stop"
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes
Add-Type -ReferencedAssemblies System.Drawing -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public static class Watch {
    delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc cb, IntPtr l);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool IsHungAppWindow(IntPtr h);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern int GetWindowText(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr h, int a, out int v, int size);
    struct RECT { public int L, T, R, B; }

    static Thread thread;
    static volatile bool running;
    static List<string> log = new List<string>();
    static Dictionary<IntPtr, string> last = new Dictionary<IntPtr, string>();
    static Stopwatch clock;

    // Every visible top-level window of processes whose name starts with prefix: "hwnd|pid|title|l,t,r,b|hung"
    public static List<string> Windows(string prefix) {
        var pids = new HashSet<uint>();
        foreach (var p in Process.GetProcesses())
            if (p.ProcessName.StartsWith(prefix, StringComparison.OrdinalIgnoreCase)) pids.Add((uint)p.Id);
        var found = new List<string>();
        EnumWindows((h, l) => {
            uint pid;
            GetWindowThreadProcessId(h, out pid);
            int cloaked;
            if (pids.Contains(pid) && IsWindowVisible(h) && !(DwmGetWindowAttribute(h, 14, out cloaked, 4) == 0 && cloaked != 0)) {
                var sb = new StringBuilder(256);
                GetWindowText(h, sb, 256);
                RECT r;
                GetWindowRect(h, out r);
                found.Add(string.Format("{0}|{1}|{2}|{3},{4},{5},{6}|{7}", h.ToInt64(), pid, sb, r.L, r.T, r.R, r.B,
                                        IsHungAppWindow(h) ? 1 : 0));
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }

    // Logs "seconds|hwnd|pid|title|rect|hung" whenever a window appears, moves, changes or goes ("gone")
    public static void Start(string prefix) {
        Stop();
        log = new List<string>();
        last = new Dictionary<IntPtr, string>();
        clock = Stopwatch.StartNew();
        running = true;
        thread = new Thread(() => {
            while (running) {
                var seen = new HashSet<IntPtr>();
                foreach (var w in Windows(prefix)) {
                    var h = new IntPtr(long.Parse(w.Split('|')[0]));
                    seen.Add(h);
                    var rest = w.Substring(w.IndexOf('|') + 1);
                    string before;
                    if (!last.TryGetValue(h, out before) || before != rest) {
                        last[h] = rest;
                        lock (log) log.Add(string.Format("{0:F2}|{1}", clock.Elapsed.TotalSeconds, w));
                    }
                }
                foreach (var h in new List<IntPtr>(last.Keys))
                    if (!seen.Contains(h)) {
                        last.Remove(h);
                        lock (log) log.Add(string.Format("{0:F2}|{1}|gone", clock.Elapsed.TotalSeconds, h.ToInt64()));
                    }
                Thread.Sleep(25);
            }
        });
        thread.IsBackground = true;
        thread.Start();
    }

    [DllImport("user32.dll")] static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] static extern void mouse_event(uint flags, int x, int y, uint data, UIntPtr extra);

    public static void Click(int x, int y) {
        SetCursorPos(x, y);
        Thread.Sleep(150);  // the app has to see the pointer arrive first, or a button under it may ignore the press
        mouse_event(0x0002, 0, 0, 0, UIntPtr.Zero);  // left down
        Thread.Sleep(50);
        mouse_event(0x0004, 0, 0, 0, UIntPtr.Zero);  // left up
    }

    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr FindWindow(string cls, string title);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string cls, string title);
    [DllImport("user32.dll")] static extern IntPtr GetDlgItem(IntPtr dlg, int id);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] static extern IntPtr SendMessage(IntPtr h, uint msg, IntPtr w, string l);
    [DllImport("user32.dll")] static extern IntPtr PostMessage(IntPtr h, uint msg, IntPtr w, IntPtr l);

    // Type a path into a Windows Open dialog's name box and press Open
    public static bool OpenInFileDialog(string title, string path) {
        var dlg = FindWindow("#32770", title);
        if (dlg == IntPtr.Zero) return false;
        var edit = FindWindowEx(FindWindowEx(GetDlgItem(dlg, 1148), IntPtr.Zero, "ComboBox", null), IntPtr.Zero, "Edit", null);
        if (edit == IntPtr.Zero) return false;
        SendMessage(edit, 0x000C, IntPtr.Zero, path);  // WM_SETTEXT
        PostMessage(GetDlgItem(dlg, 1), 0x00F5, IntPtr.Zero, IntPtr.Zero);  // BM_CLICK on Open
        return true;
    }

    [DllImport("user32.dll")] static extern bool MoveWindow(IntPtr h, int x, int y, int w, int ht, bool repaint);

    public static void Drag(int x1, int y1, int x2, int y2) {
        SetCursorPos(x1, y1);
        mouse_event(0x0002, 0, 0, 0, UIntPtr.Zero);
        for (int i = 1; i <= 30; i++) {  // in steps, or Windows never starts a drag
            SetCursorPos(x1 + (x2 - x1) * i / 30, y1 + (y2 - y1) * i / 30);
            Thread.Sleep(30);
        }
        Thread.Sleep(300);
        mouse_event(0x0004, 0, 0, 0, UIntPtr.Zero);
    }

    // Turn the wheel at a point: positive notches go down the page
    public static void Wheel(int x, int y, int notches) {
        SetCursorPos(x, y);
        mouse_event(0x0800, 0, 0, unchecked((uint)(-120 * notches)), UIntPtr.Zero);
    }

    public static void Place(long hwnd, int x, int y, int w, int h) { MoveWindow(new IntPtr(hwnd), x, y, w, h, true); }

    public static string[] Stop() {
        running = false;
        if (thread != null) thread.Join();
        thread = null;
        lock (log) return log.ToArray();
    }
}
'@

$UIA = [Windows.Automation.AutomationElement]
$Scope = [Windows.Automation.TreeScope]

function Wait-Until([scriptblock] $Test, [double] $Seconds = 20, [int] $StepMs = 250) {
    $waiting = [Diagnostics.Stopwatch]::StartNew()  # not the clock: a fresh snapshot's steps back by hours
    while ($true) {
        $got = & $Test
        if ($got -or $waiting.Elapsed.TotalSeconds -gt $Seconds) { return $got }
        Start-Sleep -Milliseconds $StepMs
    }
}

# Top-level UI Automation windows of processes whose name starts with $Prefix
function Get-AppWindows([string] $Prefix = "TelescopeDesktop") {
    $ids = @(Get-Process "$Prefix*" -ErrorAction SilentlyContinue | ForEach-Object Id)
    if (-not $ids) { return @() }
    @($UIA::RootElement.FindAll($Scope::Children, [Windows.Automation.Condition]::TrueCondition) |
        Where-Object { $ids -contains $_.Current.ProcessId })
}

# The first control named $Name (and of $Type, like "Button") in the app's windows, waiting up to $Seconds
function Find-Control([string] $Name, [string] $Type = "", [double] $Seconds = 20, [string] $Prefix = "TelescopeDesktop") {
    Wait-Until {
        $hidden = $null
        foreach ($w in Get-AppWindows $Prefix) {
            try { $all = @($w) + @($w.FindAll($Scope::Descendants, [Windows.Automation.Condition]::TrueCondition)) } catch { continue }  # it closed meanwhile
            foreach ($e in $all) {
                try {
                    if ($e.Current.Name -eq $Name -and (-not $Type -or $e.Current.ControlType.ProgrammaticName -eq "ControlType.$Type")) {
                        if (-not $e.Current.IsOffscreen) { return $e }
                        if (-not $hidden) { $hidden = $e }  # scrolled out of view, which pressing it through UI Automation doesn't mind
                    }
                } catch { }  # the element went away while looking
            }
        }
        $hidden
    } $Seconds
}

function Need-Control([string] $Name, [string] $Type = "", [double] $Seconds = 20, [string] $Prefix = "TelescopeDesktop") {
    $e = Find-Control $Name $Type $Seconds $Prefix
    if (-not $e) { throw "nothing called '$Name' $(if ($Type) { "($Type) " })showed up" }
    $e
}

$global:FirewallPrompts = 0

# Windows' firewall question ("allow public and private networks") swallows clicks elsewhere and UI Automation can't
# reach it from here, so close it the way a user dismissing it would leave things
function Close-FirewallPrompt {
    if ([Watch]::Windows("PickerHost") | Where-Object { $_ -like "*|Windows Security|*" }) {
        Get-Process PickerHost -ErrorAction SilentlyContinue | Stop-Process -Force
        $global:FirewallPrompts++
        Start-Sleep -Milliseconds 500
    }
}

function Click($Element) {
    Close-FirewallPrompt
    $r = $Element.Current.BoundingRectangle
    if ($r.Width -le 0) { throw "'$($Element.Current.Name)' isn't on screen to click" }
    [Watch]::Click([int]($r.X + $r.Width / 2), [int]($r.Y + $r.Height / 2))
}

Add-Type -AssemblyName System.Windows.Forms

# Whether rectangle $r lies wholly inside $outer
function Inside($r, $outer) {
    $r.Left -ge $outer.Left -and $r.Top -ge $outer.Top -and $r.Right -le $outer.Right -and $r.Bottom -le $outer.Bottom
}

# The top-level window a control is in: a control its window cuts off still counts as on screen, but a click on it can miss
function Top-Window($Element) {
    $walker = [Windows.Automation.TreeWalker]::ControlViewWalker
    $root = [Windows.Automation.AutomationElement]::RootElement
    $e = $Element
    while ($true) {
        $parent = $walker.GetParent($e)
        if (-not $parent -or [Windows.Automation.Automation]::Compare($parent, $root)) { return $e }
        $e = $parent
    }
}

# Press a control: a real click when it's on screen, like a user (pressing through UI Automation doesn't switch Qt's
# settings pages, and a switch that opens a question from inside that call has crashed Qt), otherwise its pattern
function Press($Element) {
    $r = $Element.Current.BoundingRectangle
    $screen = [Windows.Forms.Screen]::PrimaryScreen.WorkingArea
    $window = (Top-Window $Element).Current.BoundingRectangle
    if (-not $Element.Current.IsOffscreen -and $r.Width -gt 0 -and (Inside $r $screen) -and (Inside $r $window)) { Click $Element; return }
    foreach ($p in $Element.GetSupportedPatterns()) {
        switch ($p.ProgrammaticName) {
            "InvokePatternIdentifiers.Pattern" { $Element.GetCurrentPattern($p).Invoke(); return }
            "TogglePatternIdentifiers.Pattern" { $Element.GetCurrentPattern($p).Toggle(); return }
            "SelectionItemPatternIdentifiers.Pattern" { $Element.GetCurrentPattern($p).Select(); return }
        }
    }
    Click $Element  # some of Windows' own dialogs only take a real click
}

function Press-Control([string] $Name, [string] $Type = "", [double] $Seconds = 20, [string] $Prefix = "TelescopeDesktop") {
    Press (Need-Control $Name $Type $Seconds $Prefix)
}

# Press a control that may still be sliding into place (the Plugins page's restart bar opens over a fraction of a second, and its
# button stays disabled until it has): wait until it sits still and is enabled, looking it up again each time
function Press-Settled([string] $Name, [string] $Type = "", [double] $Seconds = 20) {
    $last = ""
    for ($i = 0; $i -lt 40; $i++) {
        $e = Need-Control $Name $Type $Seconds
        $now = $e.Current.BoundingRectangle.ToString()
        if ($now -eq $last -and $e.Current.IsEnabled) { Press $e; return }
        $last = $now
        Start-Sleep -Milliseconds 400
    }
    throw "'$Name' never sat still and enabled"
}

# A switch or check box that's on, or a tab (the Card colours choice) that's the one picked
function Is-On($Element) {
    if ($Element.GetSupportedPatterns() | Where-Object { $_.ProgrammaticName -eq "SelectionItemPatternIdentifiers.Pattern" }) {
        return $Element.GetCurrentPattern([Windows.Automation.SelectionItemPattern]::Pattern).Current.IsSelected
    }
    $Element.GetCurrentPattern([Windows.Automation.TogglePattern]::Pattern).Current.ToggleState -eq "On"
}

# The Monochrome choice of Card colours: a tab in the Rust app's Settings, a check box in the Python app's (which a Rust
# release is updated from)
function Monochrome-Control([double] $Seconds = 20) {
    $waiting = [Diagnostics.Stopwatch]::StartNew()
    do {
        $e = Find-Control "Card colours: Monochrome" "" 1  # a tab in 5.4.1, a radio button after
        if (-not $e) { $e = Find-Control "Monochrome" "CheckBox" 1 }
        if ($e) { return $e }
    } while ($waiting.Elapsed.TotalSeconds -lt $Seconds)
    throw "no Monochrome choice for the card colours showed up"
}

# A switch by its name: a button in the Rust app's tree, a check box in the Python app's
function Press-Switch([string] $Name, [double] $Seconds = 20) {
    $waiting = [Diagnostics.Stopwatch]::StartNew()
    do {
        $e = Find-Control $Name "Button" 1
        if (-not $e) { $e = Find-Control $Name "CheckBox" 1 }
        if ($e) { Press $e; return }
    } while ($waiting.Elapsed.TotalSeconds -lt $Seconds)
    throw "nothing called '$Name' (switch) showed up"
}

function Set-Text($Element, [string] $Text) {
    $Element.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).SetValue($Text)
}

# Pick $Item in a combo box: its value says what's picked, and clicking it lists the choices as texts below it (they aren't
# list items, and Expand isn't valid on it)
function Choose([string] $Combo, [string] $Item) {
    $c = Need-Control $Combo "ComboBox"
    if ($c.GetCurrentPattern([Windows.Automation.ValuePattern]::Pattern).Current.Value -eq $Item) { return }
    Click $c
    $bottom = $c.Current.BoundingRectangle.Bottom
    $named = New-Object Windows.Automation.PropertyCondition ([Windows.Automation.AutomationElement]::NameProperty), $Item
    # The Rust app lists the choices as texts below the box and, in 5.0.5, as list items too, whose rectangles are off: take a text
    # below the box first, and a list item only when it sits below the box too
    $choice = Wait-Until {
        foreach ($w in Get-AppWindows) {
            $found = $w.FindAll($Scope::Descendants, $named) |
                Where-Object { ($_.Current.ControlType.ProgrammaticName -match "ControlType\.(Text|ListItem)$") -and $_.Current.BoundingRectangle.Top -gt $bottom } |
                Sort-Object { $_.Current.ControlType.ProgrammaticName -ne "ControlType.Text" } |
                Select-Object -First 1
            if ($found) { return $found }
        }
    } 5
    if (-not $choice) { throw "'$Item' isn't one of the choices in '$Combo'" }
    Click $choice
    Start-Sleep -Milliseconds 500
}

# Scroll a Settings page, from the top, until the control called $Name is on it: what's off the page isn't in the UI tree yet
function Scroll-To([string] $Name, [string] $Type = "", [int] $Notches = 4) {
    $page = (Need-Control "Settings" "Window").Current.BoundingRectangle
    $x = [int]($page.X + $page.Width * 0.65); $y = [int]($page.Y + $page.Height * 0.6)
    [Watch]::Wheel($x, $y, -60)
    Start-Sleep -Milliseconds 500
    for ($i = 0; $i -lt 40; $i++) {
        $found = Find-Control $Name $Type 1
        # Wholly inside the page, not just touching its bottom edge, so a press in its middle lands on it
        if ($found -and -not $found.Current.IsOffscreen -and $found.Current.BoundingRectangle.Bottom -le $page.Bottom) { return $found }
        [Watch]::Wheel($x, $y, $Notches)
        Start-Sleep -Milliseconds 300
    }
    throw "nothing called '$Name' $(if ($Type) { "($Type) " })came on the page when scrolling"
}

# Scroll the main window's column of cards, from the top, until the control called $Name is in view: a window that fits a
# small screen has the cards further down below its edge, and what's off the window isn't in the UI tree
function Scroll-Main-To([string] $Name, [string] $Type = "", [int] $Notches = 4) {
    $window = Main-Window 20 -Stay
    if (-not $window) { throw "the main window isn't up" }
    $r =$window.Current.BoundingRectangle
    $x = [int]($r.X + $r.Width * 0.2); $y = [int]($r.Y + $r.Height * 0.6)
    [Watch]::Wheel($x, $y, -60)
    Start-Sleep -Milliseconds 500
    for ($i = 0; $i -lt 40; $i++) {
        $found = Find-Control $Name $Type 1
        # Wholly inside the window, not just touching its edge, so a press in its middle lands on it
        if ($found -and -not $found.Current.IsOffscreen -and (Inside $found.Current.BoundingRectangle $r)) { return $found }
        [Watch]::Wheel($x, $y, $Notches)
        Start-Sleep -Milliseconds 300
    }
    throw "nothing called '$Name' $(if ($Type) { "($Type) " })came into the main window when scrolling it"
}

# The Driver row in Settings, Virtual camera & phone: what comes after its "Driver" label up to the next row (a button named for
# what it does, Install driver, Update, Reinstall, Rename or Retry, and a text saying how the driver is). The Windows 11 build
# lists them in the "Virtual camera" group beside the label; older ones put them inside a group called "Driver"
function Driver-Items {
    $walker = [Windows.Automation.TreeWalker]::RawViewWalker
    $old = Find-Control "Driver" "Group" 1
    if ($old) {
        $c = $walker.GetFirstChild($old)
        while ($c) { $c; $c = $walker.GetNextSibling($c) }
        # Since 5.5 the group is only the row with the button, and what it says comes right after it
        $c = $walker.GetNextSibling($old)
        while ($c -and $c.Current.ControlType.ProgrammaticName -eq "ControlType.Text") { $c; $c = $walker.GetNextSibling($c) }
        return
    }
    $group = Find-Control "Virtual camera" "Group" 5
    if (-not $group) { return }
    $items = @(); $c = $walker.GetFirstChild($group)
    while ($c) { $items += $c; $c = $walker.GetNextSibling($c) }
    # 5.4.1 doesn't list the label at all: its row is the first one of the group
    $from = 0
    for ($i = 0; $i -lt $items.Count; $i++) { if ($items[$i].Current.Name -eq "Driver") { $from = $i + 1; break } }
    $buttons = 0
    foreach ($c in $items[$from..($items.Count - 1)]) {
        $type = $c.Current.ControlType.ProgrammaticName
        if ($type -eq "ControlType.Button") { $buttons++ }
        if ($type -eq "ControlType.Custom" -or $c.Current.Name -eq "ADB" -or $buttons -gt 1) { break }
        $c
    }
}

function Driver-Texts {
    Driver-Items | Where-Object { $_.Current.ControlType.ProgrammaticName -eq "ControlType.Text" } |
        ForEach-Object { $_.Current.Name } | Where-Object { $_ -and $_ -ne "Driver" }
}

# The button of the Driver row
function Press-Driver {
    $button = Driver-Items | Where-Object { $_.Current.ControlType.ProgrammaticName -eq "ControlType.Button" } | Select-Object -First 1
    if (-not $button) { throw "the Driver row has no button" }
    Press $button
}

# Open Settings (or go back to it) on one of its pages, from the main window
function Open-Settings([string] $Page = "") {
    if (Find-Control "Settings" "Window" 1) { Close-Window "Settings"; Start-Sleep 1 }
    # The first click on a window that isn't in front may only bring it there
    for ($i = 0; $i -lt 3; $i++) {
        Press-Control "Settings" "Button"
        if (Find-Control "Settings" "Window" 6) { break }
    }
    $window = Need-Control "Settings" "Window" 5
    # A press on the list can miss like the one on the button, and the window reopens on the page it was left on: look at the
    # page's heading (a text called as the list item is, but beside it) before going on
    for ($i = 0; $Page -and $i -lt 3; $i++) {
        Press-Control $Page "ListItem"
        $left = $window.Current.BoundingRectangle.Left + 250
        $shown = Wait-Until {
            foreach ($e in $window.FindAll($Scope::Descendants, [Windows.Automation.Condition]::TrueCondition)) {
                try { if ($e.Current.Name -eq $Page -and $e.Current.ControlType.ProgrammaticName -eq "ControlType.Text" -and $e.Current.BoundingRectangle.Left -gt $left) { return $true } } catch { }
            }
        } 4
        if ($shown) { break }
    }
}

# Names of every text, button and other named control in the app's windows, for "does it say X" checks
function Get-Texts([string] $Prefix = "TelescopeDesktop") {
    foreach ($w in Get-AppWindows $Prefix) {
        try { $all = $w.FindAll($Scope::Descendants, [Windows.Automation.Condition]::TrueCondition); $w.Current.Name } catch { continue }
        foreach ($e in $all) {
            try { if ($e.Current.Name -and -not $e.Current.IsOffscreen) { $e.Current.Name } } catch { }
        }
    }
}

function Close-Window([string] $Title, [string] $Prefix = "TelescopeDesktop") {
    $w = Need-Control $Title "Window" 10 $Prefix
    $w.GetCurrentPattern([Windows.Automation.WindowPattern]::Pattern).Close()
}

# Start like a user would from Explorer (so not elevated, and not a child of this job)
function Open-AsUser([string] $Path) {
    Start-Process explorer.exe -ArgumentList "`"$Path`""
}

# The main window moved inside the screen's work area, so its controls can be clicked. Whether it opened inside is the
# window_fits_screen check's business, which looks at where it first showed up.
function Bring-In($Window) {
    $screen = [Windows.Forms.Screen]::PrimaryScreen.WorkingArea
    $r = $Window.Current.BoundingRectangle
    if ($r.Left -ge $screen.Left -and $r.Top -ge $screen.Top -and $r.Right -le $screen.Right -and $r.Bottom -le $screen.Bottom) { return }
    $h = [Watch]::Windows("TelescopeDesktop") | Where-Object { $_.Split('|')[2] -eq "Telescope" } | Select-Object -First 1
    if ($h) {
        [Watch]::Place([long]$h.Split('|')[0], $screen.Left, $screen.Top, [Math]::Min([int]$r.Width, $screen.Width), [Math]::Min([int]$r.Height, $screen.Height))
        Start-Sleep -Milliseconds 700
    }
}

# Where the main window is, as "left,top,right,bottom" (the biggest window called Telescope: the splash has the same name)
function Main-Rect {
    $rects = foreach ($w in [Watch]::Windows("TelescopeDesktop")) {
        $f = $w.Split('|')
        if ($f[2] -eq "Telescope") { $r = [int[]]($f[3] -split ','); [pscustomobject]@{ Area = ($r[2] - $r[0]) * ($r[3] - $r[1]); Rect = $f[3] } }
    }
    ($rects | Sort-Object Area -Descending | Select-Object -First 1).Rect
}

function Main-Window([double] $Seconds = 120, [switch] $Stay) {
    # The Python app named its window's AutomationId; the Rust one has none, so it's the window with a Settings button in it
    $settings = New-Object Windows.Automation.AndCondition (
        (New-Object Windows.Automation.PropertyCondition ([Windows.Automation.AutomationElement]::NameProperty), "Settings"),
        (New-Object Windows.Automation.PropertyCondition ([Windows.Automation.AutomationElement]::ControlTypeProperty), ([Windows.Automation.ControlType]::Button)))
    $main = Wait-Until { Get-AppWindows | Where-Object {
                     $_.Current.Name -eq "Telescope" -and ($_.Current.AutomationId -like "*TelescopeWindow*" -or $_.FindFirst($Scope::Descendants, $settings))
                 } | Select-Object -First 1 } $Seconds 500
    if ($main -and -not $Stay) { Bring-In $main }
    $main
}

# Do something that restarts Telescope (an update, Restart now) and wait for its window to be back
function Wait-Restart([scriptblock] $Action, [double] $Seconds = 600) {
    $old = @(Get-Process TelescopeDesktop -ErrorAction SilentlyContinue | ForEach-Object Id)
    & $Action
    if (-not (Wait-Until { -not (Get-Process -Id $old -ErrorAction SilentlyContinue) } $Seconds 1)) { throw "Telescope didn't close to restart" }
    if (-not (Main-Window $Seconds)) { throw "Telescope's window didn't come back" }
    Start-Sleep 3
}
