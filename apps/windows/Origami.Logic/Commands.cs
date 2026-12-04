namespace Origami.Logic;

/// <summary>A command from the core's table (or one only this app has), with its Windows shortcut.</summary>
public sealed record CommandInfo(string Id, string Title, string? WindowsAccelerator)
{
    /// <summary>The menu this command lives in, from its ID prefix.</summary>
    public string Menu => Id.Split('.')[0] switch
    {
        "machine" => "Machine",
        "window" => "Window",
        "view" => "View",
        _ => "File",
    };
}

/// <summary>A shortcut as the core writes it: modifiers then one key joined by '+', for example "Ctrl+Shift+R".</summary>
public readonly record struct Accelerator(bool Ctrl, bool Shift, bool Alt, string Key)
{
    public static bool TryParse(string? text, out Accelerator a)
    {
        a = default;
        if (string.IsNullOrWhiteSpace(text)) return false;
        bool ctrl = false, shift = false, alt = false;
        var parts = text.Split('+');
        for (int i = 0; i < parts.Length - 1; i++)
        {
            switch (parts[i])
            {
                case "Ctrl": ctrl = true; break;
                case "Shift": shift = true; break;
                case "Alt": alt = true; break;
                default: return false; // Cmd and anything unknown are not Windows modifiers
            }
        }
        var key = parts[^1];
        if (key.Length == 0) return false;
        a = new Accelerator(ctrl, shift, alt, key);
        return true;
    }

    /// <summary>The Windows virtual-key code for the key name, or 0 for one this app does not map.</summary>
    public int VirtualKey
    {
        get
        {
            if (Key.Length == 1 && char.IsAsciiLetterOrDigit(Key[0])) return char.ToUpperInvariant(Key[0]);
            if (Key.Length is 2 or 3 && Key[0] == 'F' && int.TryParse(Key.AsSpan(1), out var n) && n is >= 1 and <= 24) return 0x70 + n - 1;
            return Key switch { "," => 0xBC, "." => 0xBE, "Enter" => 0x0D, "Delete" => 0x2E, "Tab" => 0x09, "Page Up" => 0x21, "Page Down" => 0x22, _ => 0 };
        }
    }

    /// <summary>A letter, digit or edit key pressed alone: it belongs to the focused control, so it is never a window-wide accelerator.</summary>
    public bool IsBare => !Ctrl && !Shift && !Alt && VirtualKey is not (>= 0x70 and <= 0x87);

    /// <summary>The row, 1 to 9, that Ctrl+Shift and a digit key select; 0 for any other chord. The core's table has one row for all nine.</summary>
    public static int MachineDigit(int virtualKey, bool ctrl, bool shift, bool alt) =>
        ctrl && shift && !alt && virtualKey is >= 0x31 and <= 0x39 ? virtualKey - 0x30 : 0;

    /// <summary>Whether the shortcut is taken while the guest has the keyboard: Ctrl+Shift, function keys and the four view
    /// shortcuts (Ctrl+9, Ctrl+0, Ctrl+Alt+1, Ctrl+Alt+2). The guest keeps bare Ctrl letters.</summary>
    public bool TakenOverGuest => (Ctrl && Shift) || (VirtualKey is >= 0x70 and <= 0x87) || IsViewShortcut;

    bool IsViewShortcut => Ctrl && !Shift && (Alt ? Key is "1" or "2" : Key is "9" or "0");
}
