import React, { useEffect, useState, useRef } from "react";
import { useTranslation } from "react-i18next";
import { type } from "@tauri-apps/plugin-os";
import {
  getKeyName,
  formatKeyCombination,
  normalizeKey,
  type OSType,
} from "../../lib/utils/keyboard";
import { ResetButton } from "../ui/ResetButton";
import { SettingContainer } from "../ui/SettingContainer";
import { useSettings } from "../../hooks/useSettings";
import { commands } from "@/bindings";
import { toast } from "sonner";
import { Plus, X } from "lucide-react";

interface HandyShortcutProps {
  descriptionMode?: "inline" | "tooltip";
  grouped?: boolean;
  shortcutId: string;
  disabled?: boolean;
}

type EditingState = {
  bindingIndex: number | "new";
  originalBinding: string;
} | null;

export const HandyShortcut: React.FC<HandyShortcutProps> = ({
  descriptionMode = "tooltip",
  grouped = false,
  shortcutId,
  disabled = false,
}) => {
  const { t } = useTranslation();
  const {
    getSetting,
    addBinding,
    removeBinding,
    updateBinding,
    resetBindings,
    isUpdating,
    isLoading,
  } = useSettings();
  const [keyPressed, setKeyPressed] = useState<string[]>([]);
  const [recordedKeys, setRecordedKeys] = useState<string[]>([]);
  const [editingState, setEditingState] = useState<EditingState>(null);
  const [osType, setOsType] = useState<OSType>("unknown");
  const containerRef = useRef<HTMLDivElement | null>(null);

  const bindings = getSetting("bindings") || {};

  // Detect and store OS type
  useEffect(() => {
    const detectOsType = async () => {
      try {
        const detectedType = type();
        let normalizedType: OSType;

        switch (detectedType) {
          case "macos":
            normalizedType = "macos";
            break;
          case "windows":
            normalizedType = "windows";
            break;
          case "linux":
            normalizedType = "linux";
            break;
          default:
            normalizedType = "unknown";
        }

        setOsType(normalizedType);
      } catch (error) {
        console.error("Error detecting OS type:", error);
        setOsType("unknown");
      }
    };

    detectOsType();
  }, []);

  useEffect(() => {
    // Only add event listeners when we're in editing mode
    if (editingState === null) return;

    let cleanup = false;

    // Keyboard event listeners
    const handleKeyDown = async (e: KeyboardEvent) => {
      if (cleanup) return;
      if (e.repeat) return; // ignore auto-repeat
      if (e.key === "Escape") {
        // Cancel recording
        await commands.resumeBinding(shortcutId).catch(console.error);
        setEditingState(null);
        setKeyPressed([]);
        setRecordedKeys([]);
        return;
      }
      e.preventDefault();

      // Get the key with OS-specific naming and normalize it
      const rawKey = getKeyName(e, osType);
      const key = normalizeKey(rawKey);

      if (!keyPressed.includes(key)) {
        setKeyPressed((prev) => [...prev, key]);
        // Also add to recorded keys if not already there
        if (!recordedKeys.includes(key)) {
          setRecordedKeys((prev) => [...prev, key]);
        }
      }
    };

    const handleKeyUp = async (e: KeyboardEvent) => {
      if (cleanup) return;
      e.preventDefault();

      // Get the key with OS-specific naming and normalize it
      const rawKey = getKeyName(e, osType);
      const key = normalizeKey(rawKey);

      // Remove from currently pressed keys
      setKeyPressed((prev) => prev.filter((k) => k !== key));

      // If no keys are pressed anymore, commit the shortcut
      const updatedKeyPressed = keyPressed.filter((k) => k !== key);
      if (updatedKeyPressed.length === 0 && recordedKeys.length > 0) {
        // Create the shortcut string from all recorded keys
        const newShortcut = recordedKeys.join("+");

        try {
          let success = false;

          if (editingState.bindingIndex === "new") {
            // Adding a new binding
            success = await addBinding(shortcutId, newShortcut);
            if (!success) {
              toast.error(t("settings.general.shortcut.errors.add"));
            }
          } else {
            // Updating an existing binding
            const oldBinding = editingState.originalBinding;
            success = await updateBinding(shortcutId, oldBinding, newShortcut);
            if (!success) {
              toast.error(t("settings.general.shortcut.errors.set"));
            }
          }

          // Re-register shortcuts
          await commands.resumeBinding(shortcutId).catch(console.error);
        } catch (error) {
          console.error("Failed to change binding:", error);
          toast.error(
            t("settings.general.shortcut.errors.set", {
              error: String(error),
            }),
          );
          await commands.resumeBinding(shortcutId).catch(console.error);
        }

        // Exit editing mode and reset states
        setEditingState(null);
        setKeyPressed([]);
        setRecordedKeys([]);
      }
    };

    // Add click outside handler
    const handleClickOutside = async (e: MouseEvent) => {
      if (cleanup) return;
      if (
        containerRef.current &&
        !containerRef.current.contains(e.target as Node)
      ) {
        // Cancel shortcut recording
        await commands.resumeBinding(shortcutId).catch(console.error);
        setEditingState(null);
        setKeyPressed([]);
        setRecordedKeys([]);
      }
    };

    window.addEventListener("keydown", handleKeyDown);
    window.addEventListener("keyup", handleKeyUp);
    window.addEventListener("click", handleClickOutside);

    return () => {
      cleanup = true;
      window.removeEventListener("keydown", handleKeyDown);
      window.removeEventListener("keyup", handleKeyUp);
      window.removeEventListener("click", handleClickOutside);
    };
  }, [
    keyPressed,
    recordedKeys,
    editingState,
    shortcutId,
    addBinding,
    updateBinding,
    osType,
    t,
  ]);

  // Start recording a new shortcut (editing existing)
  const startEditingBinding = async (index: number, currentBinding: string) => {
    if (editingState !== null) return; // Already editing

    // Suspend current binding to avoid firing while recording
    await commands.suspendBinding(shortcutId).catch(console.error);

    setEditingState({
      bindingIndex: index,
      originalBinding: currentBinding,
    });
    setKeyPressed([]);
    setRecordedKeys([]);
  };

  // Start recording a new binding
  const startAddingBinding = async () => {
    if (editingState !== null) return; // Already editing

    // Suspend current bindings to avoid firing while recording
    await commands.suspendBinding(shortcutId).catch(console.error);

    setEditingState({
      bindingIndex: "new",
      originalBinding: "",
    });
    setKeyPressed([]);
    setRecordedKeys([]);
  };

  // Remove a binding
  const handleRemoveBinding = async (bindingToRemove: string) => {
    const success = await removeBinding(shortcutId, bindingToRemove);
    if (!success) {
      toast.error(t("settings.general.shortcut.errors.remove"));
    }
  };

  // Format the current shortcut keys being recorded
  const formatCurrentKeys = (): string => {
    if (recordedKeys.length === 0)
      return t("settings.general.shortcut.pressKeys");

    // Use the same formatting as the display to ensure consistency
    return formatKeyCombination(recordedKeys.join("+"), osType);
  };

  // If still loading, show loading state
  if (isLoading) {
    return (
      <SettingContainer
        title={t("settings.general.shortcut.title")}
        description={t("settings.general.shortcut.description")}
        descriptionMode={descriptionMode}
        grouped={grouped}
      >
        <div className="text-sm text-mid-gray">
          {t("settings.general.shortcut.loading")}
        </div>
      </SettingContainer>
    );
  }

  // If no bindings are loaded, show empty state
  if (Object.keys(bindings).length === 0) {
    return (
      <SettingContainer
        title={t("settings.general.shortcut.title")}
        description={t("settings.general.shortcut.description")}
        descriptionMode={descriptionMode}
        grouped={grouped}
      >
        <div className="text-sm text-mid-gray">
          {t("settings.general.shortcut.none")}
        </div>
      </SettingContainer>
    );
  }

  const binding = bindings[shortcutId];
  if (!binding) {
    return (
      <SettingContainer
        title={t("settings.general.shortcut.title")}
        description={t("settings.general.shortcut.notFound")}
        descriptionMode={descriptionMode}
        grouped={grouped}
      >
        <div className="text-sm text-mid-gray">
          {t("settings.general.shortcut.none")}
        </div>
      </SettingContainer>
    );
  }

  // Get translated name and description for the binding
  const translatedName = t(
    `settings.general.shortcut.bindings.${shortcutId}.name`,
    binding.name,
  );
  const translatedDescription = t(
    `settings.general.shortcut.bindings.${shortcutId}.description`,
    binding.description,
  );

  const currentBindings = binding.current_bindings || [];
  const canRemove = currentBindings.length > 1;

  return (
    <SettingContainer
      title={translatedName}
      description={translatedDescription}
      descriptionMode={descriptionMode}
      grouped={grouped}
      disabled={disabled}
      layout="horizontal"
    >
      <div ref={containerRef} className="flex items-center flex-wrap gap-1">
        {/* Render each binding as a chip */}
        {currentBindings.map((currentBinding, index) => (
          <div key={`${shortcutId}-${index}`} className="flex items-center">
            {editingState?.bindingIndex === index ? (
              // Editing this binding
              <div className="px-2 py-1 text-sm font-semibold border border-logo-primary bg-logo-primary/30 rounded min-w-[80px] text-center">
                {formatCurrentKeys()}
              </div>
            ) : (
              // Display binding chip
              <div className="flex items-center bg-mid-gray/10 border border-mid-gray/80 rounded overflow-hidden">
                <div
                  className="px-2 py-1 text-sm font-semibold hover:bg-logo-primary/10 cursor-pointer"
                  onClick={() => startEditingBinding(index, currentBinding)}
                  title={t("settings.general.shortcut.clickToEdit")}
                >
                  {formatKeyCombination(currentBinding, osType)}
                </div>
                {canRemove && (
                  <button
                    className="px-1 py-1 hover:bg-red-500/20 hover:text-red-500 transition-colors"
                    onClick={() => handleRemoveBinding(currentBinding)}
                    title={t("settings.general.shortcut.removeBinding")}
                    disabled={isUpdating(`binding_${shortcutId}`)}
                  >
                    <X size={14} />
                  </button>
                )}
              </div>
            )}
          </div>
        ))}

        {/* Add new binding button or recording state */}
        {editingState?.bindingIndex === "new" ? (
          <div className="px-2 py-1 text-sm font-semibold border border-logo-primary bg-logo-primary/30 rounded min-w-[80px] text-center">
            {formatCurrentKeys()}
          </div>
        ) : (
          <button
            className="p-1 rounded border border-mid-gray/50 hover:border-logo-primary hover:bg-logo-primary/10 transition-colors"
            onClick={startAddingBinding}
            title={t("settings.general.shortcut.addBinding")}
            disabled={disabled || isUpdating(`binding_${shortcutId}`)}
          >
            <Plus size={16} />
          </button>
        )}

        {/* Reset button */}
        <ResetButton
          onClick={() => resetBindings(shortcutId)}
          disabled={isUpdating(`binding_${shortcutId}`)}
        />
      </div>
    </SettingContainer>
  );
};
