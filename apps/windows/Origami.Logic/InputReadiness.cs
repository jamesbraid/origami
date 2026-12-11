namespace Origami.Logic;

/// <summary>What the self-test saw when it moved the pointer over its own window with SendInput.</summary>
public sealed record InputProbe(uint Sent, uint Accepted, int LastError, bool CursorMoved, bool FrontIsOurs, string Front, bool PointIsOurs, string AtPoint);

/// <summary>Tells a runner desktop that is not taking input from an app that misbehaves, so the self-test fails once with the reason.</summary>
public static class InputReadiness
{
    /// <summary>Null when injected input reaches the app; otherwise one sentence naming what is in the way.</summary>
    public static string? Problem(InputProbe p)
    {
        if (p.Accepted < p.Sent)
            return $"SendInput accepted {p.Accepted} of {p.Sent} events (error {p.LastError}): the desktop is refusing injected input, as a locked, disconnected or non-interactive session does";
        if (!p.CursorMoved)
            return "the pointer did not move after SendInput accepted the move: the desktop is not taking input";
        if (!p.PointIsOurs)
            return $"another window covers the app: {p.AtPoint}";
        if (!p.FrontIsOurs)
            return $"the foreground window is {p.Front}, not the app";
        return null;
    }
}
