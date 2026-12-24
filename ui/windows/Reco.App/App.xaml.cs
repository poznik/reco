using System.Text.Json.Nodes;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;

namespace Reco.App;

/// <summary>Окна Reco. Когда закрыты все, программа завершается.</summary>
public partial class App : Application
{
    private static readonly TimeSpan Linger = TimeSpan.FromSeconds(30);

    private Shell? main;
    private TrayPanel? panel;
    private NameCard? card;
    private DispatcherQueueTimer leave = null!;
    private bool leaving;

    public static App One => (App)Current;

    public App()
    {
        InitializeComponent();
        UnhandledException += (_, e) =>
        {
            Hub.Fault("окно", e.Exception);
            e.Handled = true;
        };
    }

    protected override void OnLaunched(LaunchActivatedEventArgs args)
    {
        DispatcherShutdownMode = DispatcherShutdownMode.OnExplicitShutdown;
        Hub.Open(Program.First.Home);
        leave = DispatcherQueue.GetForCurrentThread().CreateTimer();
        leave.IsRepeating = false;
        leave.Tick += (_, _) => Leave();
        Paint.Follow(Current.RequestedTheme == ApplicationTheme.Dark ? ElementTheme.Dark : ElementTheme.Light);
        Obey(Program.First);
        Program.Listen(wish =>
        {
            Api.Log("asked", new JsonObject { ["what"] = wish.What });
            Obey(wish);
        });
        Api.Log("opened", new JsonObject { ["what"] = Program.First.What, ["ms"] = (int)(DateTime.Now - System.Diagnostics.Process.GetCurrentProcess().StartTime).TotalMilliseconds });
        if (Program.First.Script is { } script)
        {
            new Rehearsal(script).Run();
        }
    }

    public Shell? Main => main;

    public TrayPanel? Tray => panel;

    public NameCard? Naming => card;

    /// <summary>Есть ли что-то на экране.</summary>
    private bool Busy => main is not null || panel is { Open: true } || card is { Open: true };

    public void Obey(Wish wish)
    {
        switch (wish.What)
        {
            case "panel":
                ShowPanel(wish.Arg);
                break;
            case "name" when wish.Arg is { } place:
                ShowName(place);
                break;
            case "settings":
                ShowMain().ShowSettings(wish.Arg);
                break;
            case "setup":
                ShowMain().ShowSetup();
                break;
            case "meeting" when wish.Arg is { } id:
                Open(id);
                break;
            default:
                ShowMain();
                break;
        }
    }

    public void Open(string id)
    {
        var shell = ShowMain();
        shell.ShowRecords();
        shell.Records.Open(id);
    }

    public Shell ShowMain()
    {
        leave.Stop();
        panel?.Hide();
        if (main is null)
        {
            main = new Shell();
            main.Closed += (_, _) =>
            {
                main = null;
                Rest(TimeSpan.FromMilliseconds(100));
            };
        }

        main.Front();
        return main;
    }

    private void ShowPanel(string? at)
    {
        leave.Stop();
        if (panel is null)
        {
            panel = new TrayPanel();
            // саму панель закрывает только reco.exe перед обновлением, человек её прячет
            panel.Closed += (_, _) =>
            {
                panel = null;
                Rest(TimeSpan.FromMilliseconds(100));
            };
        }

        var point = (at ?? "").Split(',');
        panel.Toggle(point.Length == 2 && int.TryParse(point[0], out var x) && int.TryParse(point[1], out var y) ? new Windows.Graphics.PointInt32(x, y) : null);
    }

    private void ShowName(string place)
    {
        leave.Stop();
        if (card is null)
        {
            card = new NameCard();
            card.Closed += (_, _) =>
            {
                card = null;
                Rest(TimeSpan.FromMilliseconds(100));
            };
        }

        card.Toggle(place);
        // просьба могла не открыть, а закрыть правку
        Rest(Linger);
    }

    /// <summary>Панель спряталась. Ненадолго остаёмся: её часто открывают ещё раз.</summary>
    public void PanelHidden() => Rest(Linger);

    private void Rest(TimeSpan time)
    {
        if (!leaving && !Busy)
        {
            leave.Interval = time;
            leave.Start();
        }
    }

    public async void Leave()
    {
        if (leaving || Busy)
        {
            return;
        }

        try
        {
            await Acts.Finish().WaitAsync(TimeSpan.FromSeconds(5));
        }
        catch (Exception e)
        {
            Hub.Fault("завершение", e);
        }

        // за время ожидания человек мог открыть окно снова
        if (leaving || Busy)
        {
            return;
        }

        leaving = true;
        Hub.Stop();
        panel?.Close();
        card?.Close();
        using (var me = System.Diagnostics.Process.GetCurrentProcess())
        {
            Api.Log("closed", new JsonObject
            {
                ["s"] = (int)(DateTime.Now - me.StartTime).TotalSeconds, ["cpu_ms"] = (int)me.TotalProcessorTime.TotalMilliseconds,
                ["peak_mb"] = (int)(me.PeakWorkingSet64 >> 20),
            });
        }

        Api.Call("flush");
        // выход сразу за закрытием окна роняет WinUI
        await Task.Delay(100);
        Exit();
    }
}
