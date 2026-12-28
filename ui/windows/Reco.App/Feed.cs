using System.Text.Json.Nodes;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Documents;

namespace Reco.App;

/// <summary>Лента живого текста в панели у значка. Макет prototype/ui/live.html.</summary>
public sealed class Feed
{
    /// <summary>Панель открывают ради последних минут: всё сказанное за часы строилось бы секунду.</summary>
    private const int First = 200, Most = 400;

    private const string Cursor = " ▏";

    /// <summary>Подряд сказанное одним: несколько предложений одной репликой.</summary>
    private sealed record Utter(bool Me, StackPanel View, Run Text, Run Tail)
    {
        public SortedDictionary<long, string> Parts { get; } = [];
    }

    private readonly StackPanel list = new() { Spacing = 10, Padding = new Thickness(16, 10, 16, 12) };
    private readonly TextBlock note = Ui.Text("", color: "text2");
    private readonly ScrollViewer scroll;
    private readonly Button down;
    private readonly List<Utter> all = [];
    private readonly Dictionary<long, Utter> known = [];
    private long next;
    private bool asking, stick = true;
    private double last;
    private long asked;

    public Grid View { get; }

    public uint Call { get; }

    public string? Folder { get; }

    public Feed(uint call, string? folder)
    {
        (Call, Folder) = (call, folder);
        list.Children.Add(note);
        scroll = new ScrollViewer { Content = list, HorizontalScrollMode = ScrollMode.Disabled, Height = 236 };
        down = Ui.Push("К последней фразе", () =>
        {
            stick = true;
            Follow();
        }, Glyph.Down);
        (down.HorizontalAlignment, down.VerticalAlignment, down.Margin, down.Visibility) = (HorizontalAlignment.Center, VerticalAlignment.Bottom, new Thickness(0, 0, 0, 8), Visibility.Collapsed);
        View = new Grid { BorderBrush = Paint.Of("divider"), BorderThickness = new Thickness(0, 1, 0, 0) };
        View.Children.Add(scroll);
        View.Children.Add(down);
        list.SizeChanged += (_, _) => Hub.Safely("живой текст", Follow);
        scroll.ViewChanged += (_, _) => Hub.Safely("живой текст", Scrolled);
    }

    /// <summary>Лента идёт за речью, пока человек сам не прокрутил её вверх.</summary>
    private void Follow()
    {
        if (stick)
        {
            scroll.ChangeView(null, scroll.ScrollableHeight, null, true);
        }

        down.Visibility = stick ? Visibility.Collapsed : Visibility.Visible;
    }

    private void Scrolled()
    {
        var now = scroll.VerticalOffset;
        if (now >= scroll.ScrollableHeight - 24)
        {
            stick = true;
        }
        else if (now < last - 1)
        {
            stick = false;
        }

        last = now;
        down.Visibility = stick ? Visibility.Collapsed : Visibility.Visible;
    }

    /// <summary>Спрашивает новое. Зовут несколько раз в секунду, пока панель открыта.</summary>
    public async void Ask()
    {
        // слова приходят трижды в секунду, чаще спрашивать незачем
        if (asking || Environment.TickCount64 - asked < 280)
        {
            return;
        }

        (asking, asked) = (true, Environment.TickCount64);
        try
        {
            Show(await Api.Ask("live", ("id", Call), ("from", next), ("last", known.Count == 0 ? First : null)));
        }
        catch (RecoException)
        {
            // Reco закрывается или занят, спросим снова
        }
        catch (Exception e)
        {
            Hub.Fault("живой текст", e);
        }
        finally
        {
            asking = false;
        }
    }

    private void Show(JsonNode? now)
    {
        foreach (var p in now.List("phrases"))
        {
            Put((long)p.Num("id"), p.Is("me"), p.Num("s"), p.Str("text") ?? "", p.Is("going"));
        }

        next = Math.Max(next, (long)now.Num("next"));
        while (stick && known.Count > Most && all.Count > 1)
        {
            foreach (var id in all[0].Parts.Keys)
            {
                known.Remove(id);
            }

            list.Children.Remove(all[0].View);
            all.RemoveAt(0);
        }

        var text = now.Str("stage") switch
        {
            "failed" => $"Живой текст остановился: {now.Str("why")}. Запись идёт, расшифровка будет после встречи.",
            "again" => "Живой текст прервался, сейчас продолжится. Запись идёт.",
            "starting" => "Готовлюсь слушать…",
            _ => all.Count == 0 ? "Здесь появятся слова, как только кто-нибудь заговорит." : "",
        };
        if (note.Text != text)
        {
            note.Text = text;
        }

        // об обрыве говорим там, где человек читает: под последней фразой
        var last = list.Children.Count - 1;
        if (text.Length > 0 && !ReferenceEquals(list.Children[last], note))
        {
            list.Children.Remove(note);
            list.Children.Add(note);
        }

        note.Visibility = text.Length > 0 ? Visibility.Visible : Visibility.Collapsed;
    }

    private void Put(long id, bool me, double seconds, string text, bool going)
    {
        if (!known.TryGetValue(id, out var utter))
        {
            if (all.LastOrDefault() is { } previous && previous.Me == me)
            {
                utter = previous;
            }
            else
            {
                all.Add(utter = Start(me, seconds));
            }

            known[id] = utter;
        }

        utter.Parts[id] = text;
        var whole = string.Join(' ', utter.Parts.Values);
        if (utter.Text.Text != whole)
        {
            utter.Text.Text = whole;
        }

        var tail = going ? Cursor : "";
        if (utter.Tail.Text != tail)
        {
            utter.Tail.Text = tail;
        }
    }

    private Utter Start(bool me, double seconds)
    {
        var (text, tail) = (new Run(), new Run { Foreground = Paint.Of("text2") });
        var words = Ui.Text("");
        words.Inlines.Clear();
        words.Inlines.Add(text);
        words.Inlines.Add(tail);
        var view = Ui.Column(0, Ui.Row(8, Ui.Text(me ? "Я" : "Собеседники", 12, me ? "me" : "s2", bold: true), Ui.Text(Say.Clock(seconds), 12, "text3")), words);
        list.Children.Add(view);
        return new Utter(me, view, text, tail);
    }
}
