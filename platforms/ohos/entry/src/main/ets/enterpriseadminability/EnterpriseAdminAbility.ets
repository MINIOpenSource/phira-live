import { EnterpriseAdminExtensionAbility } from "@kit.MDMKit";
import { hilog } from "@kit.PerformanceAnalysisKit";
import { ensureSelfAllowedInKiosk, resetKioskWhitelistFlag } from "../utils/KioskUtils";

const DOMAIN = 0x0000;
const TAG = "Phira-EDM";

export default class EnterpriseAdminAbility extends EnterpriseAdminExtensionAbility {
  onAdminEnabled(): void {
    hilog.info(DOMAIN, TAG, "EnterpriseAdminAbility onAdminEnabled");
    resetKioskWhitelistFlag();
    ensureSelfAllowedInKiosk();
  }

  onAdminDisabled(): void {
    hilog.info(DOMAIN, TAG, "EnterpriseAdminAbility onAdminDisabled");
    resetKioskWhitelistFlag();
  }

  onKioskModeEntering(bundleName: string, accountId: number): void {
    hilog.info(
      DOMAIN,
      TAG,
      "Kiosk mode entering: bundle=%{public}s, accountId=%{public}d",
      bundleName,
      accountId,
    );
  }

  onKioskModeExiting(bundleName: string, accountId: number): void {
    hilog.info(
      DOMAIN,
      TAG,
      "Kiosk mode exiting: bundle=%{public}s, accountId=%{public}d",
      bundleName,
      accountId,
    );
  }
}
