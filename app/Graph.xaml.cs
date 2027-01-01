// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Windows.Foundation;

namespace Gigaraft;

/// <summary>The last two minutes of one value. The newest is on the right.</summary>
public sealed partial class Graph : UserControl
{
    private static readonly TimeSpan Span = TimeSpan.FromMinutes(2);

    private readonly Queue<(DateTime Time, double Share)> shares = new();

    public Graph() => InitializeComponent();

    /// <param name="share">From 0 to 1.</param>
    public void Add(double share)
    {
        var now = DateTime.UtcNow;
        shares.Enqueue((now, Math.Clamp(share, 0, 1)));
        // The first one stays a little longer, so that the curve begins at the edge.
        while (shares.Count > 2 && now - shares.ElementAt(1).Time > Span)
        {
            shares.Dequeue();
        }

        Draw();
    }

    public void Clear()
    {
        shares.Clear();
        Draw();
    }

    private void OnSizeChanged(object sender, SizeChangedEventArgs e) => Draw();

    private void Draw()
    {
        Line.Points.Clear();
        Area.Points.Clear();
        var (width, height) = (ActualWidth, ActualHeight - 2);
        if (width <= 0 || height <= 0 || shares.Count < 2)
        {
            return;
        }

        var newest = shares.Last().Time;
        double Place(DateTime time) => Math.Max(width * (1 - (newest - time) / Span), 0);
        Area.Points.Add(new Point(Place(shares.Peek().Time), height + 1));
        foreach (var (time, share) in shares)
        {
            var point = new Point(Place(time), 1 + height * (1 - share));
            Line.Points.Add(point);
            Area.Points.Add(point);
        }

        Area.Points.Add(new Point(width, height + 1));
    }
}
