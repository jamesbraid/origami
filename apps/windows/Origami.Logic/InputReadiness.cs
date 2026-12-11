namespace Origami.Logic;

/// <summary>What the self-test saw when it moved the pointer over points of its own window with SendInput.</summary>
public sealed record InputProbe(bool Accepted, int LastError, bool CursorMoved, bool FrontIsOurs, string Front, bool PointsAreOurs, string AtPoint);

/// <summary>Tells a runner desktop that is not taking input from an app that misbehaves, so the self-test fails once with the reason.</summary>
public static class InputReadiness
{
    /// <summary>
    /// Null when injected input reaches the app; otherwise one sentence naming what is in the way. A click activates its window,
    /// so a group that only clicks passes needFront false; one that types needs the app in front.
    /// </summary>
    public static string? Problem(InputProbe p, bool needFront)
    {
        if (!p.Accepted)
            return $"SendInput refused the pointer move (error {p.LastError}): the desktop is refusing injected input, as a locked, disconnected or non-interactive session does";
        if (!p.CursorMoved)
            return "the pointer did not move after SendInput accepted the move: the desktop is not taking input";
        if (!p.PointsAreOurs)
            return $"another window covers the app: {p.AtPoint}";
        if (needFront && !p.FrontIsOurs)
            return $"the foreground window is {p.Front}, not the app";
        return null;
    }
}
