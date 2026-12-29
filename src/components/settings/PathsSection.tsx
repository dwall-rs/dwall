// Responsibility: Directories & download sources group — themes directory (select / migrate) + network (mirror template / SOCKS5).
import { Button } from "@neut/ui/components/button";
import {
  changeThemesDirectory,
  type NetworkType,
  networkType,
  normalizeInteger,
  patch,
  patchSocks5,
  save,
  setNetworkType,
  settingsStore,
} from "@/store/settings.store";
import { isSocks5 } from "@/models/config";
import { t } from "@/i18n";
import { toast } from "@neut/ui/components/toast";
import { openDir, openUrl, pickDirectory } from "@/ipc";
import { runExternalAction } from "@/lib/external-action";
import { SettingsGroup } from "./SettingsGroup";
import { SettingsRow } from "./SettingsRow";
import { createMemo, Match, Switch } from "solid-js";
import {
  ExternalLink,
  Folder,
  FolderOpen,
  LoaderCircle,
  Save,
} from "@lucide/solid";
import {
  InputGroup,
  InputGroupAddon,
  InputGroupButton,
  InputGroupInput,
} from "@neut/ui/components/input-group";
import { Tabs, TabsList, TabsTrigger } from "@neut/ui/components/tabs";
import { Field, FieldGroup, FieldLabel } from "@neut/ui/components/field";
import { Input } from "@neut/ui/components/input";

const MIRROR_TEMPLATES_URL =
  "https://github.com/dwall-rs/dwall/blob/main/docs/mirror-templates.md";

export function PathsSection() {
  const network = createMemo(networkType);
  const socks = createMemo(() => {
    const n = settingsStore.config?.network;
    return isSocks5(n) ? n : { host: "", port: 1080 };
  });

  const chooseDir = async () => {
    // Same as the battery-wallpaper picker: the dialog can reject, and the caller
    // `void`-es this function.
    let dir: string | null;
    try {
      dir = await pickDirectory();
    } catch (e) {
      toast.error(t("common.operationFailed"), { description: String(e) });
      return;
    }
    if (dir) await changeThemesDirectory(dir);
  };

  return (
    <SettingsGroup
      id="settings-paths"
      icon={<Folder class="size-3.25" />}
      title={t("settings.paths.title")}
    >
      <SettingsRow
        stacked
        label={t("settings.paths.themesDir")}
        desc={t("settings.paths.themesDirDesc")}
        control={
          <div class="flex justify-between gap-2">
            <div
              data-selectable
              class="flex flex-1 items-center gap-2 overflow-hidden rounded-lg border border-border-2 bg-secondary px-3 py-2.25 font-mono text-body-sm text-muted-foreground"
            >
              <Folder class="size-3.5 shrink-0 text-muted-foreground" />
              <span class="truncate">
                {settingsStore.config?.themes_directory}
              </span>
            </div>
            <div class="flex items-center gap-2">
              <Button
                variant="outline"
                size="sm"
                class="shadow-[inset_0_0_0_1px_var(--border-2)]"
                disabled={!settingsStore.config?.themes_directory}
                onClick={() => {
                  const dir = settingsStore.config?.themes_directory;
                  if (dir) {
                    void runExternalAction("open the themes directory", () =>
                      openDir(dir),
                    );
                  }
                }}
              >
                <ExternalLink class="size-3.5" />
                {t("settings.paths.openDir")}
              </Button>
              <Button
                variant="outline"
                size="sm"
                class="shadow-[inset_0_0_0_1px_var(--border-2)]"
                disabled={settingsStore.saving || settingsStore.movingDirectory}
                onClick={() => void chooseDir()}
              >
                <FolderOpen class="size-3.5" />
                {t("settings.paths.selectDir")}
              </Button>
            </div>
          </div>
        }
      />

      <SettingsRow
        label={t("settings.paths.customThemesDir")}
        desc={t("settings.paths.customThemesDirDesc")}
        control={
          <div class="flex justify-between gap-2">
            <div
              data-selectable
              class="flex flex-1 items-center gap-2 overflow-hidden rounded-lg border border-border-2 bg-secondary px-3 py-2.25 font-mono text-body-sm text-muted-foreground"
            >
              <Folder class="size-3.5 shrink-0 text-muted-foreground" />
              <span class="truncate">
                {settingsStore.config?.customized_themes_directory}
              </span>
            </div>
            <div class="flex items-center gap-2">
              <Button
                variant="outline"
                size="sm"
                class="shadow-[inset_0_0_0_1px_var(--border-2)]"
                disabled={!settingsStore.config?.customized_themes_directory}
                onClick={() => {
                  const dir = settingsStore.config?.customized_themes_directory;
                  if (dir) {
                    void runExternalAction(
                      "open the custom themes directory",
                      () => openDir(dir),
                    );
                  }
                }}
              >
                <ExternalLink class="size-3.5" />
                {t("settings.paths.openDir")}
              </Button>
            </div>
          </div>
        }
      />

      <SettingsRow
        label={t("settings.paths.network")}
        desc={t("settings.paths.networkDesc")}
        control={
          <Tabs
            value={network()}
            onValueChange={(t) => {
              setNetworkType(t as NetworkType);
            }}
          >
            <TabsList>
              <TabsTrigger value="none">{t("settings.paths.none")}</TabsTrigger>
              <TabsTrigger value="mirror">
                {t("settings.paths.mirror")}
              </TabsTrigger>
              <TabsTrigger value="socks5">
                {t("settings.paths.socks5")}
              </TabsTrigger>
            </TabsList>
          </Tabs>
        }
      />

      <Switch>
        <Match when={network() === "mirror"}>
          <SettingsRow
            stacked
            label={t("settings.paths.mirrorTemplate")}
            desc={
              <>
                {t("settings.paths.mirrorDesc")}{" "}
                <button
                  type="button"
                  class="cursor-pointer text-primary underline"
                  onClick={() =>
                    void runExternalAction("open the mirror templates", () =>
                      openUrl(MIRROR_TEMPLATES_URL),
                    )
                  }
                >
                  {t("settings.paths.viewTemplates")}
                </button>
              </>
            }
            control={
              <InputGroup>
                <InputGroupInput
                  value={settingsStore.config?.network as string}
                  onChange={(v) => patch({ network: v })}
                  placeholder="https://ghproxy.example/https://github.com/<owner>/<repo>"
                  class="font-mono text-body-sm"
                />
                <InputGroupAddon align="inline-end">
                  <InputGroupButton
                    disabled={settingsStore.saving}
                    icon={
                      settingsStore.saving ? (
                        <LoaderCircle class="size-3.75 animate-spin" />
                      ) : (
                        <Save class="size-3.75" />
                      )
                    }
                    onClick={() => void save(["network"])}
                  />
                </InputGroupAddon>
              </InputGroup>
            }
          />
        </Match>
        <Match when={network() === "socks5"}>
          <SettingsRow
            stacked
            label="SOCKS5"
            control={
              <div class="flex items-end gap-3">
                <FieldGroup class="grid flex-1 grid-cols-2 gap-3">
                  <Field>
                    <FieldLabel>{t("settings.paths.address")}</FieldLabel>
                    <Input
                      value={socks().host}
                      onChange={(v) => patchSocks5({ host: v })}
                      placeholder="127.0.0.1"
                      class="font-mono text-body-sm"
                    />
                  </Field>
                  <Field>
                    <FieldLabel>{t("settings.paths.port")}</FieldLabel>
                    <Input
                      type="number"
                      min={1}
                      max={65535}
                      value={socks().port}
                      onChange={(v) =>
                        patchSocks5({
                          port: normalizeInteger(v, 1, 65535, 1080),
                        })
                      }
                      class="font-mono text-body-sm"
                    />
                  </Field>
                </FieldGroup>
                <Button
                  size="sm"
                  disabled={settingsStore.saving}
                  onClick={() => void save(["network"])}
                >
                  <Save class="size-3.5" />
                  {t("settings.paths.save")}
                </Button>
              </div>
            }
          />
        </Match>
      </Switch>
    </SettingsGroup>
  );
}
