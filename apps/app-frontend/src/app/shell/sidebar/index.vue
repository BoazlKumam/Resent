<script setup lang="ts">
import { CheckIcon, ChevronDownIcon, ChevronUpIcon, RadioButtonIcon, ServerStackIcon } from '@modrinth/assets'
import { defineMessages, useScrollIndicator, useVIntl } from '@modrinth/ui'
import { invoke } from '@tauri-apps/api/core'
import { OverlayScrollbars } from 'overlayscrollbars'
import { computed, onMounted, onScopeDispose, ref } from 'vue'

import { useTheme } from '@/composables/use-theme'
import FriendsList from '@/features/friends/friends-list/index.vue'
import AccountsCard from '@/features/minecraft-accounts/accounts-card.vue'
import type { MinecraftAccountsActions } from '@/features/minecraft-accounts/context'
import OnboardingChecklist from '@/features/onboarding/checklist.vue'
import type { ModrinthCredentials } from '@/helpers/mr_auth'
import { injectOnboardingChecklist } from '@/providers/onboarding-checklist'

import Promotion from './promotion.vue'

const props = defineProps<{
	credentials: ModrinthCredentials | null | undefined
	hasPlus: boolean
	showAd: boolean
	visible: boolean
	requestSignIn: () => void
}>()

const emit = defineEmits<{
	'create-instance': []
	'login-modrinth': []
}>()

const { formatMessage } = useVIntl()
const appTheme = useTheme()
const { hasLoggedIntoMinecraft, hasLoggedIntoModrinth, showChecklist } = injectOnboardingChecklist()
const showFriendsList = computed(() => !showChecklist.value || hasLoggedIntoModrinth.value)
const accounts = ref<InstanceType<typeof AccountsCard> | null>(null)
const friends = ref<InstanceType<typeof FriendsList> | null>(null)
const scrollContainer = ref<HTMLElement | null>(null)
const scrollViewport = ref<HTMLElement | null>(null)
const upgradeHeight = ref(0)
const promotionPaddingStyle = computed(() =>
	props.showAd ? { paddingBottom: `calc(1rem + ${upgradeHeight.value}px)` } : undefined,
)
const promotionFadeStyle = computed(() =>
	props.showAd ? { height: `calc(2rem + ${upgradeHeight.value}px)` } : undefined,
)
const { showTopFade, showBottomFade, checkScrollState } = useScrollIndicator(scrollViewport)

let removeScrollbarListener: (() => void) | undefined

onMounted(() => {
	if (!scrollContainer.value) return
	const scrollbars = OverlayScrollbars(scrollContainer.value)
	if (!scrollbars) return
	scrollViewport.value = scrollbars.elements().viewport
	removeScrollbarListener = scrollbars.on('updated', checkScrollState)
})

onScopeDispose(() => removeScrollbarListener?.())

const minecraftAccounts = computed<MinecraftAccountsActions | null>(() => {
	const card = accounts.value
	if (!card) return null
	return {
		loginDisabled: card.loginDisabled,
		refreshValues: card.refreshValues,
		setEquippedSkin: card.setEquippedSkin,
		setLoginDisabled: card.setLoginDisabled,
		login: card.login,
	}
})

function showAddFriendModal() {
	friends.value?.showAddFriendModal()
}

defineExpose({ minecraftAccounts, showAddFriendModal })

const scrollbarOptions = Object.freeze({
	overflow: {
		x: 'hidden',
		y: 'scroll',
	},
})

const messages = defineMessages({
	playingAs: {
		id: 'app.sidebar.playing-as',
		defaultMessage: 'Playing as',
	},
})

type HostingMode = 'automatic' | 'manual' | 'off'

const hostingMode = ref<HostingMode>('manual')
const hostingActive = ref(false)
const worldHostingOpen = ref(false)

const hostingModes: { id: HostingMode; label: string }[] = [
	{ id: 'automatic', label: 'Automatic' },
	{ id: 'manual', label: 'Manual' },
	{ id: 'off', label: 'Off' },
]

async function refreshHostingState() {
	try {
		hostingMode.value = await invoke<HostingMode>('plugin:tunnels|get_hosting_mode')
		const status = await invoke<{ running: boolean }>('plugin:tunnels|get_tunnel_status')
		hostingActive.value = status.running
	} catch {
		// ignore startup poll errors
	}
}

async function selectHostingMode(mode: HostingMode) {
	try {
		hostingMode.value = await invoke<HostingMode>('plugin:tunnels|set_hosting_mode', { mode })
		const status = await invoke<{ running: boolean }>('plugin:tunnels|get_tunnel_status')
		hostingActive.value = status.running
	} catch (err) {
		console.error('Failed to change hosting mode:', err)
	}
}

onMounted(() => {
	void refreshHostingState()
})
</script>

<template>
	<div
		class="app-sidebar mt-px relative flex h-[calc(100vh-var(--top-bar-height))] w-[--right-bar-width] shrink-0 flex-col overflow-visible border-0 border-l border-[--brand-gradient-border] before:pointer-events-none before:absolute before:inset-y-0 before:-left-8 before:w-8 before:content-['']"
		:class="{
			'before:shadow-[-15px_0_15px_-15px_rgba(0,0,0,0.1)_inset]': appTheme.advancedRendering,
		}"
	>
		<div class="relative flex min-h-0 grow shrink flex-col">
			<div
				ref="scrollContainer"
				v-overlay-scrollbars="scrollbarOptions"
				class="app-sidebar-scrollable relative min-h-0 grow shrink"
				data-overlayscrollbars-initialize
			>
				<div class="flex min-h-full flex-col">
					<OnboardingChecklist
						@create-instance="emit('create-instance')"
						@login-minecraft="accounts?.login()"
						@login-modrinth="emit('login-modrinth')"
					/>
					<div
						id="sidebar-teleport-target"
						class="sidebar-teleport-content empty:hidden"
						:style="promotionPaddingStyle"
					></div>
					<div
						class="sidebar-default-content mt-auto hidden flex-col pb-2 pt-1"
						:class="{ 'sidebar-enabled': visible }"
					>
						<section class="px-4 py-2">
							<div class="w-full overflow-hidden text-base">
								<div
									class="grid transition-[grid-template-rows] duration-200 ease-in-out motion-reduce:transition-none"
									:class="worldHostingOpen ? 'grid-rows-[1fr]' : 'grid-rows-[0fr]'"
									:inert="!worldHostingOpen"
								>
									<div class="overflow-hidden">
										<div
											class="flex flex-col gap-2 rounded-t-2xl border border-b-0 border-surface-5 bg-button-bg p-3"
										>
											<button
												v-for="item in hostingModes"
												:key="item.id"
												type="button"
												class="flex h-10 w-full cursor-pointer items-center gap-2 rounded-xl border border-button-border bg-button-bg px-4 py-2.5 text-left text-primary shadow-[0_1px_0.5px_rgb(0_0_0_/_12%)] transition-[filter] hover:brightness-110 active:brightness-90"
												:class="{
													'!border-[var(--color-brand-stroke)] text-contrast': hostingMode === item.id,
												}"
												@click="selectHostingMode(item.id)"
											>
												<span
													v-if="hostingMode === item.id"
													class="relative left-px mr-0.5 flex size-[18px] items-center justify-center rounded-full bg-[var(--color-brand)]"
												>
													<CheckIcon class="size-3 text-white [stroke-width:3]" />
												</span>
												<RadioButtonIcon v-else class="size-5 shrink-0 text-secondary" />
												<span class="min-w-0 truncate font-medium leading-5">
													{{ item.label }}
												</span>
											</button>
											<router-link
												to="/hosting/manage/"
												class="mt-1 flex h-9 w-full items-center justify-center rounded-xl border border-button-border bg-surface-4 px-3 text-xs font-semibold text-contrast no-underline transition-[filter] hover:brightness-110"
											>
												Open Worlds
											</router-link>
										</div>
									</div>
								</div>
								<button
									type="button"
									class="flex w-full cursor-pointer items-center justify-between border border-button-border bg-button-bg p-3 text-left text-contrast transition-[filter] hover:brightness-110"
									:class="worldHostingOpen ? 'rounded-b-2xl' : 'rounded-2xl'"
									@click="worldHostingOpen = !worldHostingOpen"
								>
									<span class="flex items-center gap-2 font-semibold leading-6">
										<ServerStackIcon class="size-4 shrink-0 text-[var(--color-brand)]" />
										<span>World Hosting</span>
										<span
											v-if="hostingActive"
											class="size-2 rounded-full bg-[#22c55e]"
											title="Hosting Online"
										/>
									</span>
									<ChevronDownIcon v-if="worldHostingOpen" class="size-5 shrink-0 text-secondary" />
									<ChevronUpIcon v-else class="size-5 shrink-0 text-secondary" />
								</button>
							</div>
						</section>
						<div v-show="hasLoggedIntoMinecraft" class="sidebar-divider" aria-hidden="true" />
						<section v-show="hasLoggedIntoMinecraft" class="px-4 py-2" :style="promotionPaddingStyle">
							<div class="mb-2 flex h-6 items-center">
								<h3 class="m-0 min-w-0 truncate text-base font-semibold text-contrast">
									{{ formatMessage(messages.playingAs) }}
								</h3>
							</div>
							<Suspense>
								<AccountsCard ref="accounts" />
							</Suspense>
						</section>
					</div>
				</div>
			</div>
			<div
				class="sidebar-scroll-fade pointer-events-none absolute inset-x-0 top-0 z-10 h-8 rotate-180 transition-opacity duration-200 motion-reduce:transition-none"
				:class="showTopFade ? 'opacity-100' : 'opacity-0'"
				aria-hidden="true"
			/>
			<div
				class="sidebar-scroll-fade pointer-events-none absolute inset-x-0 bottom-0 z-10 h-8 transition-opacity duration-200 motion-reduce:transition-none"
				:class="showAd || showBottomFade ? 'opacity-100' : 'opacity-0'"
				:style="promotionFadeStyle"
				aria-hidden="true"
			/>
		</div>
		<Promotion v-if="showAd" @upgrade-height="upgradeHeight = $event" />
	</div>
</template>

<style scoped>
.app-sidebar {
	background: var(--brand-gradient-bg);
	--color-button-bg: var(--brand-gradient-button);
	--surface-4: var(--brand-gradient-button);
	--color-button-bg-hover: var(--brand-gradient-border);
	--surface-5: var(--brand-gradient-border);
	--color-divider: var(--brand-gradient-border);
	--color-divider-dark: var(--brand-gradient-border);
}

.sidebar-teleport-content:empty + .sidebar-default-content.sidebar-enabled {
	display: flex;
}

.sidebar-divider {
	margin: 0.5rem 1rem;
	border-top: 1px solid var(--surface-5);
}

.sidebar-scroll-fade {
	background: var(--brand-gradient-fade-out-color);
}
</style>
