import { invoke } from "@tauri-apps/api/core";

export type Site = {
  id: string;
  name: string;
  url: string;
  category: string;
  account: string;
  has_password: boolean;
};

type SiteChange = { cleanup_pending: boolean };
export type SiteList = SiteChange & { categories: string[]; sites: Site[] };
export type SiteInput = Pick<Site, "name" | "url" | "category" | "account"> & {
  id: string | null;
  password: { action: "keep" | "remove" } | { action: "set"; value: string };
};

export const listSites = () => invoke<SiteList>("list_sites");
export const retrySiteStorage = () => invoke<SiteList>("retry_site_storage");
export const saveSite = (site: SiteInput) => invoke<SiteChange>("save_site", { site });
export const deleteSite = (id: string) => invoke<SiteChange>("delete_site", { id });
export const openSite = (id: string) => invoke<void>("open_site", { id });
export const revealSitePassword = (id: string) => invoke<string>("reveal_site_password", { id });
export const retrySiteCredentialCleanup = () => invoke<SiteChange>("retry_site_credential_cleanup");
