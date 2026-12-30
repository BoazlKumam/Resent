<template>
	<div
		v-if="accounts.length === 0"
		class="card-surface flex flex-col gap-3 bg-button-bg border-surface-5 rounded-xl p-3 shadow-none"
	>
		<span>{{ formatMessage(messages.notSignedIn) }}</span>
		<Button type="colored" color="brand" :disabled="loginDisabled" @click="login()">
			<LogInIcon v-if="!loginDisabled" />
			<SpinnerIcon v-else class="animate-spin" />
			{{ formatMessage(messages.signInToMinecraft) }}
		</Button>
	</div>
	<TeleportOverflowMenu
		v-else
		:label="formatMessage(commonMessages.switchAccountButton)"
		:options="menuOptions"
		:icon-only="false"
		type="quiet"
		placement="bottom"
		match-trigger-width
		class="card-surface !h-auto w-full !justify-start gap-2 rounded-xl !border border-surface-5 !bg-button-bg !px-3 !py-2 text-left shadow-none"
		@open="open = true"
		@close="open = false"
	>
		<Avatar size="36px" :src="selectedAccount ? avatarUrl : STEVE_HEAD" />
		<span class="flex w-full min-w-0 flex-col items-start">
			<span class="w-full truncate text-left text-contrast">{{
				selectedAccount ? selectedAccount.profile.name : formatMessage(messages.selectAccount)
			}}</span>
			<span class="text-xs font-normal text-secondary">{{
				formatMessage(messages.minecraftAccount)
			}}</span>
		</span>
		<ChevronDownIcon
			class="ml-auto shrink-0 text-secondary transition-transform duration-150"
			:class="{ 'rotate-180': open }"
			aria-hidden="true"
		/>
		<template v-for="account in accounts" :key="account.profile.id" #[accountOptionId(account)]>
			<Avatar :src="getAccountAvatarUrl(account)" size="24px" />
			<span class="truncate">{{ account.profile.name }}</span>
		</template>
	</TeleportOverflowMenu>

	<Teleport to="body">
		<div
			v-if="showLoginModal"
			class="fixed inset-0 z-[9999] flex items-center justify-center bg-black/65 p-4"
			@click.self="showLoginModal = false"
		>
			<form
				class="flex w-full max-w-sm flex-col gap-3 rounded-2xl border border-surface-5 bg-bg-raised p-5 shadow-xl"
				@submit.prevent="submitPasswordLogin"
			>
				<h2 class="m-0 text-lg font-bold text-contrast">Sign in to Minecraft</h2>
				<p class="m-0 text-xs text-secondary">Enter your account username and password.</p>
				<input
					v-model="loginUsername"
					type="text"
					placeholder="Username"
					required
					autofocus
					class="rounded-lg border border-surface-5 bg-button-bg px-3 py-2 text-sm text-contrast outline-none"
				/>
				<input
					v-model="loginPassword"
					type="password"
					placeholder="Password"
					required
					class="rounded-lg border border-surface-5 bg-button-bg px-3 py-2 text-sm text-contrast outline-none"
				/>
				<span v-if="loginError" class="text-xs text-red">{{ loginError }}</span>
				<div class="mt-1 flex justify-end gap-2">
					<Button type="button" @click="showLoginModal = false">Cancel</Button>
					<Button type="colored" color="brand" :disabled="loginDisabled" @click="submitPasswordLogin">
						{{ loginDisabled ? 'Signing in...' : 'Sign In' }}
					</Button>
				</div>
			</form>
		</div>
	</Teleport>
</template>

<script setup lang="ts">
import { ChevronDownIcon, LogInIcon, PlusIcon, SpinnerIcon, XIcon } from '@modrinth/assets'
import {
	Avatar,
	Button,
	type ButtonMenuOption,
	commonMessages,
	defineMessages,
	injectNotificationManager,
	TeleportOverflowMenu,
	useVIntl,
} from '@modrinth/ui'
import type { Ref } from 'vue'
import { computed, onMounted, onUnmounted, ref } from 'vue'

import { useAppEvent } from '@/composables/use-app-event'
import { handleSevereError } from '@/composables/use-error.js'
import {
	get_default_user,
	login_password,
	remove_user,
	set_default_user,
	users,
} from '@/helpers/auth'
import type { Skin } from '@/helpers/skins'
import { get_available_skins } from '@/helpers/skins'
import { renderSkinHead } from '@/platform/app-lib/skins/commands'

const { formatMessage } = useVIntl()
const { handleError } = injectNotificationManager()

const emit = defineEmits<{
	change: []
}>()

type MinecraftCredential = {
	profile: {
		id: string
		name: string
	}
}

const STEVE_HEAD = 'https://launcher-files.modrinth.com/assets/steve_head.png'

const accounts: Ref<MinecraftCredential[]> = ref([])
const open = ref(false)

const loginDisabled = ref(false)
const defaultUser = ref<string | undefined>()
const equippedSkin = ref<Skin | null>(null)
const equippedHeadUrl = ref<string>()
let headRequest = 0
let skinRequest = 0

async function updateHeadUrl(skin: Skin | null) {
	const request = ++headRequest
	equippedHeadUrl.value = undefined
	if (!skin) return
	const url = await renderSkinHead(skin)
	if (request === headRequest) equippedHeadUrl.value = url
}

onMounted(() => {
	window.addEventListener('mc-auth-lab:open-login', login)
})

onUnmounted(() => {
	window.removeEventListener('mc-auth-lab:open-login', login)
	headRequest++
	skinRequest++
})

async function refreshAccounts() {
	defaultUser.value = await get_default_user().catch(handleError)
	const userList = await users().catch(handleError)
	accounts.value = Array.isArray(userList) ? [...userList] : []
	accounts.value.sort((a, b) => (a.profile?.name ?? '').localeCompare(b.profile?.name ?? ''))
}

/** Fetching skins can wait on Mojang for a long time when offline, so the card never blocks on it. */
async function refreshEquippedSkin() {
	const request = ++skinRequest
	try {
		const skins = await get_available_skins()
		if (request !== skinRequest) return
		equippedSkin.value = skins.find((skin) => skin.is_equipped) ?? null

		await updateHeadUrl(equippedSkin.value)
	} catch {
		if (request !== skinRequest) return
		equippedSkin.value = null
		void updateHeadUrl(null)
	}
}

async function refreshValues() {
	await refreshAccounts()
	await refreshEquippedSkin()
}

async function setEquippedSkin(skin: Skin) {
	skinRequest++
	equippedSkin.value = skin

	try {
		await updateHeadUrl(skin)
	} catch (error) {
		console.warn('Failed to get head render for equipped skin:', error)
	}
}

function setLoginDisabled(value: boolean) {
	loginDisabled.value = value
}

defineExpose({
	refreshValues,
	setEquippedSkin,
	setLoginDisabled,
	login,
	loginDisabled,
})

await refreshAccounts()
void refreshEquippedSkin()

const selectedAccount = computed(() =>
	accounts.value.find((account) => account.profile.id === defaultUser.value),
)

const avatarUrl = computed(() => {
	if (equippedSkin.value?.texture_key) {
		const cachedUrl = equippedHeadUrl.value
		if (cachedUrl) {
			return cachedUrl
		}
		return `https://mc-heads.net/avatar/${equippedSkin.value.texture_key}/128`
	}
	if (selectedAccount.value?.profile?.id) {
		return `https://mc-heads.net/avatar/${selectedAccount.value.profile.id}/128`
	}
	return STEVE_HEAD
})

function isSelected(account: MinecraftCredential) {
	return selectedAccount.value?.profile.id === account.profile.id
}

function accountOptionId(account: MinecraftCredential) {
	return `account-${account.profile.id}`
}

const menuOptions = computed<ButtonMenuOption[]>(() => [
	...accounts.value.map((account) => ({
		id: accountOptionId(account),
		label: account.profile.name,
		selected: isSelected(account),
		action: () => {
			if (!isSelected(account)) void setAccount(account)
		},
		trailingAction: {
			label: formatMessage(messages.removeAccount),
			icon: XIcon,
			color: 'red' as const,
			action: () => void logout(account.profile.id),
		},
	})),
	{ type: 'divider' },
	{
		id: 'add-account',
		label: formatMessage(messages.addAccount),
		icon: PlusIcon,
		disabled: loginDisabled.value,
		action: () => void login(),
	},
])

function getAccountAvatarUrl(account: MinecraftCredential) {
	if (
		account.profile.id === selectedAccount.value?.profile?.id &&
		equippedSkin.value?.texture_key
	) {
		const cachedUrl = equippedHeadUrl.value
		if (cachedUrl) {
			return cachedUrl
		}
	}
	return `https://mc-heads.net/avatar/${account.profile.id}/128`
}

async function setAccount(account: MinecraftCredential) {
	defaultUser.value = account.profile.id
	await set_default_user(account.profile.id).catch(handleError)
	await refreshValues()
	emit('change')
}

const showLoginModal = ref(false)
const loginUsername = ref('')
const loginPassword = ref('')
const loginError = ref('')

async function login() {
	loginError.value = ''
	loginUsername.value = ''
	loginPassword.value = ''
	showLoginModal.value = true
}

async function submitPasswordLogin() {
	loginDisabled.value = true
	loginError.value = ''
	try {
		const loggedIn = await login_password(loginUsername.value, loginPassword.value)
		if (loggedIn) {
			await setAccount(loggedIn)
			showLoginModal.value = false
		}
	} catch (error) {
		loginError.value = error instanceof Error ? error.message : String(error)
	} finally {
		loginDisabled.value = false
	}
}

async function logout(id: string) {
	await remove_user(id).catch(handleError)
	await refreshValues()
	if (!selectedAccount.value && accounts.value.length > 0) {
		await setAccount(accounts.value[0])
	} else {
		emit('change')
	}
}

useAppEvent('process', async (e) => {
	if (e.event === 'launched') {
		await refreshValues()
	}
})

const messages = defineMessages({
	notSignedIn: {
		id: 'minecraft-account.not-signed-in',
		defaultMessage: 'Not signed in',
	},
	addAccount: {
		id: 'minecraft-account.add-account',
		defaultMessage: 'Add account',
	},
	removeAccount: {
		id: 'minecraft-account.remove-account',
		defaultMessage: 'Remove account',
	},
	selectAccount: {
		id: 'minecraft-account.select-account',
		defaultMessage: 'Select account',
	},
	minecraftAccount: {
		id: 'minecraft-account.label',
		defaultMessage: 'Minecraft account',
	},
	signInToMinecraft: {
		id: 'minecraft-account.sign-in',
		defaultMessage: 'Sign in to Minecraft',
	},
})
</script>
