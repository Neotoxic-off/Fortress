import type { PairingView } from "./devices.js";
import { formatCount } from "./model.js";
import type { PairingState, Person, Role, SharedFolder } from "./schema.js";
import type { Space } from "./space.js";

export type OpenFolder = Extract<SharedFolder, { state: "open" }>;

/** What the user may do with the items of a space. */
export interface Permissions {
  readonly edit: boolean;
  /** Delete for good. */
  readonly purge: boolean;
}

export const ROLE_LABELS: Readonly<Record<Role, string>> = {
  viewer: "Can view",
  editor: "Can edit",
  owner: "Owner",
};

const EVERYTHING: Permissions = { edit: true, purge: true };
const NOTHING: Permissions = { edit: false, purge: false };

export function isOpenFolder(folder: SharedFolder): folder is OpenFolder {
  return folder.state === "open";
}

/** The open shared folder `space` names; undefined for the vault, or once it closed. */
export function openFolder(folders: readonly SharedFolder[], space: Space): OpenFolder | undefined {
  return folders.filter(isOpenFolder).find((folder: OpenFolder) => folder.id === space);
}

export function permissionsIn(space: Space, folders: readonly SharedFolder[]): Permissions {
  if (space === null) return EVERYTHING;
  const role: Role | null = openFolder(folders, space)?.role ?? null;
  if (role === null) return NOTHING;
  return { edit: role !== "viewer", purge: role === "owner" };
}

/** The shared folders items can be copied into. */
export function writableFolders(folders: readonly SharedFolder[]): OpenFolder[] {
  return folders
    .filter(isOpenFolder)
    .filter((folder: OpenFolder) => permissionsIn(folder.id, folders).edit);
}

/** What the title bar adds about a shared folder; empty when there is nothing to say. */
export function folderNote(folder: OpenFolder): string {
  const notes: string[] = [];
  if (folder.role === null) notes.push("You were removed, so nothing new arrives");
  else if (folder.role === "viewer") notes.push("View only");
  if (folder.filesLeft > 0) notes.push(`${formatCount(folder.filesLeft, "file")} still to arrive`);
  return notes.join(" · ");
}

/** The roles `me` may give `person`; none when `me` has no say. Only the founder names owners. */
export function offeredRoles(me: Person, person: Person): readonly Role[] {
  if (me.role !== "owner" || person.isMe || person.isFounder || person.role === null) return [];
  if (me.isFounder) return ["viewer", "editor", "owner"];
  return person.role === "owner" ? [] : ["viewer", "editor"];
}

export function personName(person: Person): string {
  return person.name ?? "Not here yet";
}

export function personDetail(person: Person): string {
  const parts: string[] = [];
  if (person.isMe) parts.push("You");
  if (person.isFounder) parts.push("Made this folder");
  return parts.join(" · ");
}

/** What the invitation dialog shows for each step. */
export function invitationView(pairing: PairingState, folder: string): PairingView {
  switch (pairing.state) {
    case "waiting":
      return {
        step: "waiting",
        title: "Invite someone",
        message: "Send them the invitation, then stay here:",
        name: folder,
      };
    case "asking":
      return {
        step: "asking",
        title: "Type their code",
        message:
          "Someone wants to join. Ask the person you invited, by voice or in person, for the 6 digits they see. Never take them from a message.",
        name: pairing.name,
      };
    case "sending":
      return {
        step: "sending",
        title: "Waiting for them",
        message: "The code is right. They now choose “Join” on their device.",
        name: null,
      };
    case "added":
      return {
        step: "added",
        title: "They joined",
        message: "The files arrive while Fortress is open and unlocked on both devices.",
        name: pairing.name,
      };
    case "declined":
      return failed("They received nothing.");
    case "failed":
      return failed(pairing.reason);
    case "idle":
      return failed("The time to join is over.");
  }
}

function failed(message: string): PairingView {
  return { step: "failed", title: "Nobody joined", message, name: null };
}
