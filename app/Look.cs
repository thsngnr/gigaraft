// SPDX-License-Identifier: GPL-3.0-only. Additional permission: see NOTICE.md
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.Foundation;

namespace Gigaraft;

/// <summary>How something is drawn. The names are also the visual states in Mark.xaml and Bar.xaml.</summary>
public enum Look
{
    Flow,
    Check,
    Wait,
    Pause,
    Offline,
    Problem,
    Done,
    Slow,
    Away,
    Gone,
    Plank,
    PlankChosen,
}

/// <summary>The sign in front of a download or a file.</summary>
public sealed partial class Mark : UserControl
{
    public static readonly DependencyProperty LookProperty = DependencyProperty.Register(
        nameof(Look), typeof(Look), typeof(Mark), new(Look.Wait, (sender, _) => ((Mark)sender).Draw()));

    public Mark()
    {
        InitializeComponent();
        Draw();
    }

    public Look Look
    {
        get => (Look)GetValue(LookProperty);
        set => SetValue(LookProperty, value);
    }

    private void Draw() => VisualStateManager.GoToState(this, Look.ToString(), false);
}

/// <summary>
/// A bar whose end has the slope of the logo. A notch shows where an interrupted download went on.
/// The row next to it says the same in words, so screen readers skip it.
/// </summary>
public sealed partial class Bar : UserControl
{
    public static readonly DependencyProperty LookProperty = DependencyProperty.Register(
        nameof(Look), typeof(Look), typeof(Bar), new(Look.Wait, (sender, _) => ((Bar)sender).Paint()));

    public static readonly DependencyProperty PercentProperty = DependencyProperty.Register(
        nameof(Percent), typeof(double), typeof(Bar), new(0.0, (sender, _) => ((Bar)sender).Reshape()));

    public static readonly DependencyProperty KeptProperty = DependencyProperty.Register(
        nameof(Kept), typeof(double), typeof(Bar), new(0.0, (sender, _) => ((Bar)sender).Reshape()));

    /// <summary>Horizontal shift per unit of height.</summary>
    private const double Slope = 0.6;

    public Bar()
    {
        InitializeComponent();
        Paint();
    }

    public Look Look
    {
        get => (Look)GetValue(LookProperty);
        set => SetValue(LookProperty, value);
    }

    public double Percent
    {
        get => (double)GetValue(PercentProperty);
        set => SetValue(PercentProperty, value);
    }

    /// <summary>Percent that was already there. 0 draws no notch.</summary>
    public double Kept
    {
        get => (double)GetValue(KeptProperty);
        set => SetValue(KeptProperty, value);
    }

    private void OnSizeChanged(object sender, SizeChangedEventArgs e) => Reshape();

    private void Paint() => VisualStateManager.GoToState(this, Look.ToString(), false);

    private void Reshape()
    {
        var (width, height) = (Area.ActualWidth, Area.ActualHeight);
        var shift = height * Slope;
        var end = width * Math.Clamp(Percent, 0, 100) / 100;
        var kept = Kept > 0 ? Math.Min(width * Kept / 100, end) : 0;
        Front.Points = end > 0 ? Slanted(0, Math.Max(end, shift), height, shift, straight: true) : [];
        Earlier.Points = kept > shift ? Slanted(0, kept, height, shift, straight: true) : [];
        Notch.Points = kept > shift ? Slanted(kept, kept + 3, height, shift, straight: false) : [];
    }

    private static PointCollection Slanted(double left, double right, double height, double shift, bool straight) =>
    [
        new Point(left, 0), new Point(right, 0), new Point(right - shift, height), new Point(straight ? left : left - shift, height),
    ];
}
