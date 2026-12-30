/** The model catalog (/admin/api/models), grouped by API family; shared by Models and the playground. */
import { api } from "@/lib/api";

export interface CatalogModel {
  id: string;
  in_plan: boolean;
  aliases: string[];
  notes: string[];
}

export interface Family {
  id: string;
  title: string;
  method: string;
  endpoint: string;
  summary: string;
  notes: string[];
  usage: { kind: string; unit: string; requests: number; units: number } | null;
  playground: boolean;
  examples: { curl: string; python: string } | null;
  models: CatalogModel[];
}

export interface Catalog {
  families: Family[];
  usage_days: number;
  catalog_error?: string;
  default_voice?: string;
}

let cached: Promise<Catalog> | null = null;

/** Loaded once per page load; `refresh` fetches again (the Models page does, for fresh usage). */
export function loadCatalog(refresh = false): Promise<Catalog> {
  if (!cached || refresh) {
    cached = api<Catalog>("models").catch((e) => {
      cached = null;
      throw e;
    });
  }
  return cached;
}

/** The name to call a model by: its first alias if it has one, else its id. */
export const callName = (m: CatalogModel) => m.aliases[0] ?? m.id;

/** Fills an example template with this gateway's URLs and a model. */
export function fillExample(template: string, model: string, origin = location.origin): string {
  const base = `${origin}/v1`;
  return template
    .replaceAll("{base}", base)
    .replaceAll("{ws}", base.replace(/^http/, "ws"))
    .replaceAll("{model}", model);
}
