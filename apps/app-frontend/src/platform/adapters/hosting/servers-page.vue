<script setup lang="ts">
import {
	CheckIcon,
	DownloadIcon,
	PlayIcon,
	RefreshCwIcon,
	ServerStackIcon,
	StopCircleIcon,
	TrashIcon,
} from '@modrinth/assets'
import { Button, IconButton } from '@modrinth/ui'
import { invoke } from '@tauri-apps/api/core'
import { onMounted, onUnmounted, ref } from 'vue'

import { useRootBreadcrumb } from '@/shared/breadcrumbs'

useRootBreadcrumb({
	slot: 'root',
	id: 'servers',
	label: 'Worlds',
	to: '/hosting/manage/',
	visual: { type: 'icon', component: ServerStackIcon },
})

type HostingMode = 'automatic' | 'manual' | 'off'

interface TunnelStatus {
	status: 'running' | 'stopped' | 'ready' | 'ready_for_vps' | 'error'
	running: boolean
	provider: string | null
	binary_found: boolean
	local_address: string
	public_address: string | null
	share_code: string | null
	pack_url: string | null
	shared_instance_name: string | null
	message: string
}

interface ShareableInstance {
	id: string
	name: string
	gameVersion: string
	loader: string
	loaderVersion: string | null
}

interface DirectoryRoom {
	id: string
	roomName: string
	hostName: string
	gameVersion: string
	loader: string
	loaderVersion: string | null
	packMode: 'recommended' | 'required'
	online: boolean
	players: string[]
	playerCount: number
	maxPlayers: number
	hasPack: boolean
}

interface JoinSharedResult {
	instanceId: string
	instanceName: string
	gameAddress: string
	launched: boolean
	syncedFiles: number
	compatible: boolean
	needsSync: boolean
	message: string
}

interface ManagedPack {
	id: string
	name: string
	version: string
	minecraft_version: string
	loader: string
	loader_version: string
	pack_url: string
	description: string
	active: boolean
	synced: boolean
	synced_at: string | null
	local_path: string | null
}

interface ManagedPacksResponse {
	packs: ManagedPack[]
	source_url: string
	reachable: boolean
	error: string | null
}

const tunnelStatus = ref<TunnelStatus | null>(null)
const tunnelLoading = ref(false)
const tunnelError = ref<string | null>(null)
const hostingMode = ref<HostingMode>('manual')
const shareableInstances = ref<ShareableInstance[]>([])
const selectedInstanceId = ref<string>('')
const packMode = ref<'recommended' | 'required'>('recommended')

const rooms = ref<DirectoryRoom[]>([])
const roomsLoading = ref(false)
const roomsError = ref<string | null>(null)
const joiningRoomId = ref<string | null>(null)
const needsSyncRoomId = ref<string | null>(null)
const joinMessage = ref<string | null>(null)

const packsResponse = ref<ManagedPacksResponse | null>(null)
const packsLoading = ref(false)
const syncingPackId = ref<string | null>(null)
const packError = ref<string | null>(null)

let pollTimer: ReturnType<typeof setInterval> | null = null
let roomsInFlight = false

async function refreshTunnelStatus() {
	try {
		tunnelStatus.value = await invoke<TunnelStatus>('plugin:tunnels|get_tunnel_status')
		hostingMode.value = await invoke<HostingMode>('plugin:tunnels|get_hosting_mode')
	} catch {
		// ignore poll errors
	}
}

async function loadShareableInstances() {
	try {
		const list = await invoke<ShareableInstance[]>('plugin:tunnels|list_shareable_instances')
		shareableInstances.value = list
		if (!selectedInstanceId.value && list.length > 0) {
			selectedInstanceId.value = list[0].id
		}
	} catch {
		shareableInstances.value = []
	}
}

async function refreshRooms(background = false) {
	if (roomsInFlight) return
	roomsInFlight = true
	if (!background) roomsLoading.value = true
	try {
		rooms.value = await invoke<DirectoryRoom[]>('plugin:tunnels|list_directory_rooms')
		roomsError.value = null
	} catch (err) {
		roomsError.value = `Failed to load rooms: ${String(err)}`
	} finally {
		roomsInFlight = false
		if (!background) roomsLoading.value = false
	}
}

async function startHosting() {
	if (!selectedInstanceId.value) return
	tunnelLoading.value = true
	tunnelError.value = null
	try {
		tunnelStatus.value = await invoke<TunnelStatus>('plugin:tunnels|host_directory_room', {
			instanceId: selectedInstanceId.value,
			packMode: packMode.value,
			port: null,
		})
		await refreshRooms(true)
	} catch (err) {
		tunnelError.value = `Failed to start hosting: ${String(err)}`
	} finally {
		tunnelLoading.value = false
	}
}

async function stopHosting() {
	tunnelLoading.value = true
	tunnelError.value = null
	try {
		tunnelStatus.value = await invoke<TunnelStatus>('plugin:tunnels|stop_tunnel')
		await refreshRooms(true)
	} catch (err) {
		tunnelError.value = `Failed to stop hosting: ${String(err)}`
	} finally {
		tunnelLoading.value = false
	}
}

async function joinRoom(roomId: string, syncPack = false) {
	joiningRoomId.value = roomId
	needsSyncRoomId.value = null
	joinMessage.value = syncPack
		? 'Syncing host mods, resourcepacks & configs (keeping your options.txt)...'
		: 'Checking compatibility & joining...'
	try {
		const res = await invoke<JoinSharedResult>('plugin:tunnels|join_directory_room', {
			roomId,
			syncPack,
		})
		joinMessage.value = res.message
		if (!res.compatible && res.needsSync) {
			needsSyncRoomId.value = roomId
		}
	} catch (err) {
		joinMessage.value = `Failed to join: ${String(err)}`
	} finally {
		joiningRoomId.value = null
	}
}

async function refreshManagedPacks() {
	packsLoading.value = true
	packError.value = null
	try {
		packsResponse.value = await invoke<ManagedPacksResponse>('plugin:tunnels|get_managed_packs')
	} catch (err) {
		packError.value = String(err)
	} finally {
		packsLoading.value = false
	}
}

async function syncPack(packId: string) {
	syncingPackId.value = packId
	packError.value = null
	try {
		await invoke('plugin:tunnels|sync_managed_pack', { packId })
		await refreshManagedPacks()
	} catch (err) {
		packError.value = String(err)
	} finally {
		syncingPackId.value = null
	}
}

async function removePack(packId: string) {
	syncingPackId.value = packId
	packError.value = null
	try {
		await invoke('plugin:tunnels|remove_managed_pack', { packId })
		await refreshManagedPacks()
	} catch (err) {
		packError.value = String(err)
	} finally {
		syncingPackId.value = null
	}
}

onMounted(() => {
	void refreshTunnelStatus()
	void loadShareableInstances()
	void refreshRooms()
	void refreshManagedPacks()
	pollTimer = setInterval(() => {
		void refreshRooms(true)
		void refreshTunnelStatus()
	}, 8000)
})

onUnmounted(() => {
	if (pollTimer) clearInterval(pollTimer)
})
</script>

<template>
	<div class="p-6 flex flex-col gap-6 max-w-5xl mx-auto">
		<!-- Header matching Modrinth app pages -->
		<div class="flex flex-wrap items-center justify-between gap-4">
			<div class="flex flex-col gap-1">
				<h1 class="m-0 text-2xl font-bold text-contrast">Worlds</h1>
				<p class="m-0 text-sm text-secondary">
					Join online friends or host your own world—no IPs or codes required.
				</p>
			</div>
			<div class="flex items-center gap-2">
				<span
					class="inline-flex items-center gap-1.5 rounded-full border border-button-border bg-button-bg px-3 py-1 text-xs font-semibold text-primary"
				>
					<span
						class="size-2 rounded-full"
						:class="
							hostingMode === 'off'
								? 'bg-surface-5'
								: tunnelStatus?.running
									? 'bg-[#22c55e]'
									: 'bg-[var(--color-brand)]'
						"
					/>
					Mode: <span class="capitalize text-contrast">{{ hostingMode }}</span>
				</span>
				<Button
					v-if="tunnelStatus?.running"
					type="base"
					:disabled="tunnelLoading"
					@click="stopHosting"
				>
					<StopCircleIcon />
					Stop Hosting
				</Button>
			</div>
		</div>

		<!-- Host Controls Card (Modrinth button-bg / card-surface style) -->
		<div
			v-if="hostingMode !== 'off'"
			class="flex flex-col gap-4 rounded-2xl border border-button-border bg-button-bg p-5"
		>
			<div class="flex flex-wrap items-center justify-between gap-3">
				<div class="flex flex-col gap-0.5">
					<h2 class="m-0 text-base font-semibold text-contrast">
						{{ tunnelStatus?.running ? `Hosting ${tunnelStatus.shared_instance_name || 'World'}` : 'Host a World' }}
					</h2>
					<p class="m-0 text-xs text-secondary">
						{{
							tunnelStatus?.running
								? tunnelStatus.message
								: hostingMode === 'automatic'
									? 'Automatic mode active: open any world to LAN in Minecraft to appear Online.'
									: 'Choose an instance and pack policy, then click Host World.'
						}}
					</p>
				</div>
				<Button
					v-if="!tunnelStatus?.running"
					type="colored"
					color="brand"
					:disabled="tunnelLoading || !selectedInstanceId"
					@click="startHosting"
				>
					<PlayIcon />
					{{ tunnelLoading ? 'Starting...' : 'Host World' }}
				</Button>
			</div>

			<p v-if="tunnelError" class="m-0 text-xs text-red">{{ tunnelError }}</p>

			<div v-if="!tunnelStatus?.running" class="flex flex-wrap items-center justify-between gap-4 border-0 border-t border-surface-4 pt-4">
				<!-- Instance pills -->
				<div class="flex flex-wrap items-center gap-2">
					<span class="text-xs font-semibold text-secondary mr-1">Instance:</span>
					<button
						v-for="inst in shareableInstances"
						:key="inst.id"
						type="button"
						class="flex h-8 cursor-pointer items-center gap-1.5 rounded-xl border border-button-border bg-surface-3 px-3 text-xs font-medium text-primary transition-[filter] hover:brightness-110"
						:class="{
							'!border-[var(--color-brand-stroke)] !bg-[var(--color-brand-highlight)] !text-contrast':
								selectedInstanceId === inst.id,
						}"
						@click="selectedInstanceId = inst.id"
					>
						<CheckIcon v-if="selectedInstanceId === inst.id" class="size-3.5 text-[var(--color-brand)]" />
						<span>{{ inst.name }}</span>
						<span class="text-secondary">({{ inst.gameVersion }})</span>
					</button>
				</div>

				<!-- Pack Policy segmented pills -->
				<div class="flex items-center gap-1.5 rounded-xl border border-button-border bg-surface-3 p-1">
					<button
						type="button"
						class="cursor-pointer rounded-lg border-0 px-3 py-1 text-xs font-semibold transition-colors"
						:class="
							packMode === 'recommended'
								? 'bg-[var(--color-brand)] text-white'
								: 'bg-transparent text-secondary hover:text-contrast'
						"
						@click="packMode = 'recommended'"
					>
						Recommended (Sync Pack)
					</button>
					<button
						type="button"
						class="cursor-pointer rounded-lg border-0 px-3 py-1 text-xs font-semibold transition-colors"
						:class="
							packMode === 'required'
								? 'bg-[var(--color-brand)] text-white'
								: 'bg-transparent text-secondary hover:text-contrast'
						"
						@click="packMode = 'required'"
					>
						Required (Version Check)
					</button>
				</div>
			</div>
		</div>

		<!-- Friends & Worlds Directory -->
		<div class="flex flex-col gap-3 rounded-2xl border border-button-border bg-button-bg p-5">
			<div class="flex items-center justify-between gap-2">
				<h2 class="m-0 text-base font-semibold text-contrast">Friends &amp; Worlds</h2>
				<Button size="sm" :disabled="roomsLoading" @click="refreshRooms()">
					<RefreshCwIcon />
					Refresh
				</Button>
			</div>

			<p v-if="roomsError" class="m-0 text-xs text-red">{{ roomsError }}</p>

			<p v-if="joinMessage" class="m-0 rounded-xl border border-surface-4 bg-surface-3 px-3 py-2 text-xs text-primary">
				{{ joinMessage }}
			</p>

			<div v-if="rooms.length === 0" class="py-6 text-center text-sm text-secondary">
				No worlds hosted right now.
			</div>

			<div v-else class="flex flex-col gap-2">
				<div
					v-for="room in rooms"
					:key="room.id"
					class="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-button-border bg-surface-3 p-3.5"
				>
					<div class="flex flex-col gap-1">
						<div class="flex flex-wrap items-center gap-2">
							<span
								class="size-2.5 rounded-full"
								:class="room.online ? 'bg-[#22c55e]' : 'bg-surface-5'"
							/>
							<span class="font-semibold text-contrast">{{ room.roomName }}</span>
							<span
								class="rounded-full px-2 py-0.5 text-[11px] font-semibold"
								:class="
									room.online
										? 'bg-[#22c55e]/15 text-[#22c55e]'
										: 'bg-surface-4 text-secondary'
								"
							>
								{{ room.online ? 'Online' : 'Offline' }}
							</span>
							<span class="rounded-full bg-surface-4 px-2 py-0.5 text-[11px] text-secondary">
								{{ room.packMode === 'recommended' ? 'Recommended · Sync Pack' : 'Required · Version Check' }}
							</span>
						</div>
						<div class="text-xs text-secondary">
							Host: {{ room.hostName }} · MC {{ room.gameVersion }} ({{ room.loader }}) ·
							<template v-if="room.online">
								{{ room.playerCount }}/{{ room.maxPlayers }} online
								<span v-if="room.players.length">({{ room.players.join(', ') }})</span>
							</template>
							<template v-else>0/{{ room.maxPlayers }} online</template>
						</div>
					</div>

					<div class="flex items-center gap-2">
						<Button
							v-if="needsSyncRoomId === room.id"
							size="sm"
							type="colored"
							color="brand"
							:disabled="!room.online || joiningRoomId === room.id"
							@click="joinRoom(room.id, true)"
						>
							<DownloadIcon />
							Sync Pack &amp; Join
						</Button>
						<Button
							size="sm"
							type="colored"
							color="brand"
							:disabled="!room.online || joiningRoomId === room.id"
							@click="joinRoom(room.id, false)"
						>
							<PlayIcon />
							{{ joiningRoomId === room.id ? 'Joining...' : 'Join' }}
						</Button>
					</div>
				</div>
			</div>
		</div>

		<!-- Managed Modpacks -->
		<div
			v-if="packError || (packsResponse?.reachable && packsResponse.packs.length > 0)"
			class="flex flex-col gap-3 rounded-2xl border border-button-border bg-button-bg p-5"
		>
			<div class="flex items-center justify-between gap-2">
				<h2 class="m-0 text-base font-semibold text-contrast">Managed Modpacks</h2>
				<Button size="sm" :disabled="packsLoading" @click="refreshManagedPacks">
					<RefreshCwIcon />
					Refresh
				</Button>
			</div>

			<div v-if="packsResponse?.reachable && packsResponse.packs.length > 0" class="flex flex-col gap-2">
				<div
					v-for="pack in packsResponse.packs"
					:key="pack.id"
					class="flex flex-wrap items-center justify-between gap-3 rounded-xl border border-button-border bg-surface-3 p-3.5"
				>
					<div class="flex flex-col gap-0.5">
						<span class="font-semibold text-contrast">{{ pack.name }} v{{ pack.version }}</span>
						<span class="text-xs text-secondary">
							MC {{ pack.minecraft_version }} · {{ pack.loader }} {{ pack.loader_version }}
						</span>
					</div>
					<div class="flex items-center gap-2">
						<Button
							size="sm"
							type="colored"
							color="brand"
							:disabled="syncingPackId === pack.id"
							@click="syncPack(pack.id)"
						>
							<DownloadIcon />
							{{ pack.synced ? 'Update' : 'Sync' }}
						</Button>
						<IconButton
							v-if="pack.synced"
							size="sm"
							label="Remove modpack"
							:disabled="syncingPackId === pack.id"
							@click="removePack(pack.id)"
						>
							<TrashIcon />
						</IconButton>
					</div>
				</div>
			</div>

			<p v-if="packError" class="m-0 text-xs text-red">{{ packError }}</p>
		</div>
	</div>
</template>
