// Responsibility: Appearance & language group — three options + palette + title bar + its separator + language. Note: "follow the system" is the "System" option among the three.
import { SettingsGroup } from "./SettingsGroup";
import { SettingsRow } from "./SettingsRow";
import { ThemeSegmented } from "./ThemeSegmented";
import { LanguageRow } from "./LanguageRow";
import { Switch } from "@neut/ui/components/switch";
import { patch, settingsStore } from "@/store/settings.store";
import { setTitlebarBorder, uiStore } from "@/store/ui.store";
import { titleBarMatchesContent } from "@/store/ui.selectors";
import { t } from "@/i18n";
import { Sparkles } from "@lucide/solid";
import { Show } from "solid-js";
import { useSaveFlash } from "./useSaveFlash";

export function AppearanceSection() {
  const { flash, ok } = useSaveFlash();

  return (
    <SettingsGroup
      id="settings-appearance"
      icon={<Sparkles class="size-3.25" />}
      title={t("settings.appearance.title")}
    >
      <SettingsRow
        label={t("settings.appearance.appearanceLabel")}
        desc={t("settings.appearance.appearanceDesc")}
        control={<ThemeSegmented />}
      />
      <SettingsRow
        label={t("settings.appearance.titleBar")}
        okShow={flash() === "titleBar"}
        desc={t("settings.appearance.titleBarDesc")}
        control={
          <Switch
            checked={
              settingsStore.config?.title_bar_color_follows_windows_theme
            }
            onCheckedChange={(checked) => {
              patch({ title_bar_color_follows_windows_theme: checked });
              void ok("titleBar", ["title_bar_color_follows_windows_theme"]);
            }}
          />
        }
      />
      {/* Only while the title bar has no colour of its own: once it follows the Windows
            theme, the two areas are visibly different and the switch would be decoration. */}
      <Show when={titleBarMatchesContent()}>
        <SettingsRow
          label={t("settings.appearance.contentBorder")}
          desc={t("settings.appearance.contentBorderDesc")}
          control={
            <Switch
              checked={uiStore.titlebarBorder}
              onCheckedChange={(checked) => setTitlebarBorder(checked)}
            />
          }
        />
      </Show>
      <SettingsRow
        label={t("settings.appearance.languageLabel")}
        desc={t("settings.appearance.languageDesc")}
        control={<LanguageRow />}
      />
    </SettingsGroup>
  );
}
