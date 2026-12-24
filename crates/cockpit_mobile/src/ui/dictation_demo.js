// A made-up recognizer for the demo, where the page has none: it hears the same words each time.
window.yetackSpeech ??= (() => {
  const english = { tag: "en-US", name: "English", region: "United States" };
  const french = { tag: "fr-FR", name: "French", region: "France" };
  const german = { tag: "de-DE", name: "German", region: "Germany" };
  const sentences = ["Drop the entries that are too old,", "and run the whole suite."];
  const say = (event) => window.yetackHeard?.(event);
  const installed = [english];
  const downloadable = [french, german];
  let timers = [];
  let listening = null;
  const later = (milliseconds, action) => timers.push(setTimeout(action, milliseconds));
  const end = () => {
    timers.forEach(clearTimeout);
    timers.forEach(clearInterval);
    timers = [];
    listening = null;
  };
  return {
    recognizes: () => true,
    support: () =>
      say({
        type: "support",
        phone_language: english,
        on_device: true,
        service: true,
        is_listed: true,
        installed,
        pending: [],
        downloadable,
        online: [],
      }),
    listen: (session) => {
      end();
      listening = { session, last: "" };
      timers.push(setInterval(() => say({ type: "level", level: Math.random() }), 120));
      later(300, () => say({ type: "ready", session }));
      let at = 800;
      for (const sentence of sentences) {
        const words = sentence.split(" ");
        words.forEach((_, count) => {
          const text = words.slice(0, count + 1).join(" ");
          later(at += 250, () => {
            listening.last = text;
            say({ type: "words", session, text });
          });
        });
        later(at += 400, () => {
          listening.last = "";
          say({ type: "settled", session, text: sentence });
        });
      }
    },
    stop: () => {
      if (!listening) return;
      const { session, last } = listening;
      end();
      later(600, () => {
        if (last) say({ type: "settled", session, text: last });
        say({ type: "ended", session });
      });
    },
    cancel: end,
    download: (tag) => {
      const at = downloadable.findIndex((language) => language.tag === tag);
      if (at < 0) return;
      setTimeout(() => {
        const [language] = downloadable.splice(at, 1);
        installed.push(language);
        say({ type: "downloaded", language: language.name });
      }, 1500);
    },
    openSettings: () => {},
  };
})();
