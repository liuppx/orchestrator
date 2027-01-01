import { useRef, useState } from 'react'
import { ListFilter, Pencil } from 'lucide-react'

import { Button } from '../../components/ui/button'
import { Input } from '../../components/ui/input'
import { Select } from '../../components/ui/select'
import type { Machine, MachineProfile } from '../../platform/agents/machines'
import { useUpdateMachineProfile } from '../../platform/agents/machines'

const fields = { environment: '环境', group: '分组', region: '区域', provider: '云厂商' }
const filters = { ...fields, tags: '标签' }
const inputs = { ...fields, public_ip: '公网 IP', private_ip: '内网 IP' }
type Field = keyof typeof inputs
export type ProfileFilters = Partial<Record<keyof typeof filters, string>>

export function MachineFilters({ machines, value, change }: {
  machines: Machine[]; value: ProfileFilters; change: (next: ProfileFilters) => void
}) {
  return <div className="machine-filters" role="group" aria-label="筛选机器">
    <ListFilter size={17} aria-hidden />
    {(Object.keys(filters) as (keyof typeof filters)[]).map((key) => {
      const selected = value[key] ?? ''
      const values = new Set(machines.flatMap((m) => m.profile?.[key] ?? []))
      if (selected) values.add(selected)
      return <Select aria-label={'筛选' + filters[key]} key={key} value={selected}
        onChange={(event) => change({ ...value, [key]: event.target.value })}>
        <option value="">全部{filters[key]}</option>
        {Array.from(values).sort((a, b) => a.localeCompare(b, 'zh-CN')).map((option) =>
          <option key={option} value={option}>{option}</option>)}
      </Select>
    })}
    <Button size="sm" variant="ghost" disabled={!Object.values(value).some(Boolean)}
      onClick={() => change({})}>清除筛选</Button>
  </div>
}

function ProfileEditor({ machine, wallet, disabled, onSaved }: {
  machine: Machine; wallet: string | null; disabled: boolean; onSaved: (profile: MachineProfile) => void
}) {
  const dialog = useRef<HTMLDialogElement>(null)
  const save = useUpdateMachineProfile(wallet, machine.id)
  const [revision, setRevision] = useState(0)
  const [draft, setDraft] = useState<Partial<Record<Field | 'tags', string>>>({})
  const [error, setError] = useState('')
  const changed = revision !== machine.profile_revision
  const blocked = changed || disabled || save.isPending
  function submit() {
    if (blocked) return
    const profile: MachineProfile = {}
    const label = /^[a-zA-Z0-9一-鿿][a-zA-Z0-9一-鿿._-]*$/
    for (const key of Object.keys(inputs) as Field[]) {
      const text = draft[key]?.trim()
      if (!text) continue
      if (key in fields && !label.test(text)) {
        setError(inputs[key] + '格式不正确，请使用中文、英文或数字，可用短横线、下划线和点分隔。')
        return
      }
      profile[key] = text
    }
    const tags = (draft.tags ?? '').split(/[,，\s]+/).filter(Boolean)
    if (tags.length > 16 || tags.some((tag) => tag.length > 24 || !label.test(tag))) {
      setError('最多 16 个标签，每个最多 24 个字符，请检查标签格式。')
      return
    }
    if (new Set(tags.map((tag) => tag.toLowerCase())).size !== tags.length) {
      setError('请删除重复标签。')
      return
    }
    if (tags.length) profile.tags = tags
    save.mutate({ expected_revision: revision, profile }, {
      onSuccess: () => { dialog.current?.close(); onSaved(profile) },
    })
  }
  function input(key: Field | 'tags', title: string) {
    return <label key={key}>{title}
      <Input value={draft[key] ?? ''} autoComplete="off" spellCheck={false}
        placeholder={key === 'tags' ? '用空格或逗号分隔' : '未设置'}
        maxLength={key === 'tags' ? 420 : key.endsWith('_ip') ? 45 : 48}
        disabled={save.isPending} onChange={(event) => {
          setDraft({ ...draft, [key]: event.target.value })
          setError('')
          if (save.isError) save.reset()
        }} />
    </label>
  }
  return <>
    <Button variant="ghost" size="sm" disabled={disabled} onClick={() => {
      save.reset()
      setError('')
      setRevision(machine.profile_revision ?? 0)
      setDraft({ ...machine.profile, tags: machine.profile?.tags?.join(', ') })
      dialog.current?.showModal()
    }}><Pencil size={13} />编辑属性</Button>
    <dialog ref={dialog} className="machine-confirm machine-rename profile-editor"
      aria-labelledby="profile-title" onCancel={(event) => { if (save.isPending) event.preventDefault() }}>
      <form onSubmit={(event) => { event.preventDefault(); submit() }}>
        <h2 id="profile-title">编辑机器属性</h2>
        <p><strong>{machine.display_name ?? machine.id}</strong> · Hub ID　{machine.id}</p>
        <div className="profile-inputs">
          {(Object.keys(inputs) as Field[]).map((key) => input(key, inputs[key]))}
        </div>
        {input('tags', '标签')}
        <p>留空可清除原值。IP 仅供机器操作员查阅，不会改变网络配置或命令目标。</p>
        {changed && !save.isPending && <p role="alert">属性已更新，请关闭后重新编辑。</p>}
        {(error || save.error) && <p role="alert">{error || save.error?.message}</p>}
        <footer>
          <Button type="button" variant="outline" disabled={save.isPending} onClick={() => dialog.current?.close()}>取消</Button>
          <Button type="submit" disabled={blocked}>{save.isPending ? '保存中…' : '保存属性'}</Button>
        </footer>
      </form>
    </dialog>
  </>
}

export function ProfileSummary({ machine, wallet, disabled, onSaved }: {
  machine: Machine; wallet: string | null; disabled: boolean; onSaved?: (profile: MachineProfile) => void
}) {
  const profile = machine.profile
  if (!profile) return null
  return <div className="machine-profile">
    <div>
      {(Object.keys(inputs) as Field[]).map((key) => profile[key] &&
        <span key={key}>{inputs[key]} <strong>{profile[key]}</strong></span>)}
      {profile.tags?.map((tag) => <span className="profile-tag" key={tag}>{tag}</span>)}
      {!Object.keys(profile).length && <span>尚未设置机器属性</span>}
    </div>
    {machine.can_edit_profile && onSaved && <ProfileEditor machine={machine} wallet={wallet} disabled={disabled} onSaved={onSaved} />}
  </div>
}
