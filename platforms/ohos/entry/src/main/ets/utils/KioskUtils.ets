import { bundleManager, common, kioskManager, Want } from "@kit.AbilityKit";
import { applicationManager } from "@kit.MDMKit";
import { BusinessError } from "@kit.BasicServicesKit";
import { hilog } from "@kit.PerformanceAnalysisKit";

const DOMAIN = 0x0000;
const TAG = "Phira-Kiosk";
const ADMIN_ABILITY_NAME = "EnterpriseAdminAbility";

let isKioskWhitelistConfigured = false;

export function ensureSelfAllowedInKiosk(): boolean {
  if (isKioskWhitelistConfigured) {
    return true;
  }
  try {
    const bundleInfo = bundleManager.getBundleInfoForSelfSync(
      bundleManager.BundleFlag.GET_BUNDLE_INFO_WITH_SIGNATURE_INFO,
    );
    const appIdentifier = bundleInfo.signatureInfo?.appIdentifier;
    if (!appIdentifier) {
      hilog.error(DOMAIN, TAG, "Cannot configure Kiosk whitelist: empty appIdentifier");
      return false;
    }
    const adminWant: Want = {
      bundleName: bundleInfo.name,
      abilityName: ADMIN_ABILITY_NAME,
    };
    applicationManager.setAllowedKioskApps(adminWant, [appIdentifier]);
    isKioskWhitelistConfigured = true;
    hilog.info(DOMAIN, TAG, "Configured Kiosk whitelist for appIdentifier=%{public}s", appIdentifier);
    return true;
  } catch (err) {
    const error = err as BusinessError;
    hilog.warn(
      DOMAIN,
      TAG,
      "setAllowedKioskApps failed (code=%{public}d): %{public}s",
      error.code,
      error.message,
    );
    return false;
  }
}

export function resetKioskWhitelistFlag(): void {
  isKioskWhitelistConfigured = false;
}

export async function enterKiosk(context: common.UIAbilityContext): Promise<void> {
  ensureSelfAllowedInKiosk();
  try {
    await kioskManager.enterKioskMode(context);
    hilog.info(DOMAIN, TAG, "Entered Kiosk mode");
  } catch (err) {
    const error = err as BusinessError;
    if (error.code === 16000111) {
      // Already in Kiosk mode
      return;
    }
    hilog.warn(
      DOMAIN,
      TAG,
      "enterKioskMode failed (code=%{public}d): %{public}s",
      error.code,
      error.message,
    );
  }
}

export async function exitKiosk(context: common.UIAbilityContext): Promise<void> {
  try {
    await kioskManager.exitKioskMode(context);
    hilog.info(DOMAIN, TAG, "Exited Kiosk mode");
  } catch (err) {
    const error = err as BusinessError;
    if (error.code === 16000112) {
      // Not currently in Kiosk mode
      return;
    }
    hilog.warn(
      DOMAIN,
      TAG,
      "exitKioskMode failed (code=%{public}d): %{public}s",
      error.code,
      error.message,
    );
  }
}
