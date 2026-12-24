using System.IO.Pipes;
using System.Security.Cryptography;
using System.Text;
using Microsoft.UI.Dispatching;
using Microsoft.UI.Xaml;

namespace Reco.App;

/// <summary>Чего от окна хотят: ключи запуска.</summary>
public sealed record Wish(string Home, string What, string? Arg, string? Script)
{
    public static Wish Read(string[] args)
    {
        var home = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), "Reco");
        var (what, arg, script) = ("main", (string?)null, (string?)null);
        for (var i = 0; i < args.Length; i++)
        {
            var next = i + 1 < args.Length && !args[i + 1].StartsWith("--", StringComparison.Ordinal) ? args[i + 1] : null;
            switch (args[i])
            {
                case "--home" when next is not null:
                    home = next;
                    break;
                case "--script":
                    script = next;
                    break;
                case "--main" or "--settings" or "--setup" or "--meeting" or "--panel" or "--name":
                    (what, arg) = (args[i][2..], next);
                    break;
            }
        }

        // окно, открытое из трея, проверка проводит по шагам через переменную
        return new Wish(home, what, arg, script ?? Environment.GetEnvironmentVariable("RECO_UI_SCRIPT"));
    }
}

public static class Program
{
    public static Wish First { get; private set; } = null!;

    private static string pipe = "";

    [STAThread]
    private static int Main(string[] args)
    {
        First = Wish.Read(args);
        var place = SHA256.HashData(Encoding.UTF8.GetBytes(First.Home.ToLowerInvariant().Replace('\\', '/')));
        pipe = $"reco-ui {Convert.ToHexString(place, 0, 8)}";
        using var alone = new Mutex(true, $@"Local\{pipe}", out var first);
        if (!first && Pass(args))
        {
            return 0;
        }

        WinRT.ComWrappersSupport.InitializeComWrappers();
        Application.Start(start =>
        {
            SynchronizationContext.SetSynchronizationContext(new DispatcherQueueSynchronizationContext(DispatcherQueue.GetForCurrentThread()));
            GC.KeepAlive(new App());
        });
        return 0;
    }

    /// <summary>Отдаёт просьбу окну, которое уже работает.</summary>
    private static bool Pass(string[] args)
    {
        try
        {
            using var line = new NamedPipeClientStream(".", pipe, PipeDirection.InOut, PipeOptions.CurrentUserOnly);
            line.Connect(2000);
            using var reader = new StreamReader(line);
            using var writer = new StreamWriter(line);
            // выйти вперёд первый экземпляр сможет, только если ему это разрешит тот, кого запустил человек
            Native.AllowSetForegroundWindow(int.Parse(reader.ReadLine() ?? "0"));
            writer.WriteLine(string.Join('\t', args));
            writer.Flush();
            return true;
        }
        catch (Exception e) when (e is IOException or TimeoutException or UnauthorizedAccessException)
        {
            // первый как раз закрывается
            return false;
        }
    }

    /// <summary>Ждёт просьбы от следующих запусков.</summary>
    public static async void Listen(Action<Wish> obey)
    {
        while (true)
        {
            try
            {
                await using var line = new NamedPipeServerStream(pipe, PipeDirection.InOut, 1, PipeTransmissionMode.Byte, PipeOptions.Asynchronous | PipeOptions.CurrentUserOnly);
                await line.WaitForConnectionAsync();
                using var reader = new StreamReader(line, leaveOpen: true);
                await using var writer = new StreamWriter(line, leaveOpen: true);
                await writer.WriteLineAsync(Environment.ProcessId.ToString());
                await writer.FlushAsync();
                var args = await reader.ReadLineAsync();
                Hub.Safely("просьба", () => obey(Wish.Read((args ?? "").Split('\t'))));
            }
            catch (IOException)
            {
                await Task.Delay(200);
            }
        }
    }
}
