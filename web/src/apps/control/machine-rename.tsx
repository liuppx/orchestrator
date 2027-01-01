import { useRef, useState } from 'react'
import { Pencil } from 'lucide-react'

import { Button } from '../../components/ui/button'
import { Input } from '../../components/ui/input'
import { useRenameMachine } from '../../platform/agents/machines'
import type { Machine } from '../../platform/agents/machines'

const nameRule = /^[a-z][a-z0-9]{0,11}-[a-z][a-z0-9]{0,23}-(0[1-9]|[1-9][0-9])$/

export function MachineRename({ machine, wallet, disabled, onSaved }: {
  machine: Machine; wallet: string | null; disabled: boolean; onSaved: () => void
}) {
  const dialog = useRef<HTMLDialogElement>(null)
  const rename = useRenameMachine(wallet, machine.id)
  const current = machine.display_name ?? machine.id
  const [original, setOriginal] = useState(current)
  const [name, setName] = useState(current)
  const changed = original !== current
  const invalid = name !== original && !nameRule.test(name)
  const canSave = !changed && !disabled && !rename.isPending && !invalid && name !== original
  return <>
    <Button variant="ghost" size="sm" disabled={disabled} onClick={() => {
      rename.reset()
      setOriginal(current)
      setName(current)
      dialog.current?.showModal()
    }}><Pencil size={13} />重命名</Button>
    <dialog ref={dialog} className="machine-confirm machine-rename" aria-labelledby="rename-title"
      onCancel={(event) => { if (rename.isPending) event.preventDefault() }}>
      <form onSubmit={(event) => {
        event.preventDefault()
        if (!canSave) return
        rename.mutate({ display_name: name, expected_name: original }, {
          onSuccess: () => { dialog.current?.close(); onSaved() },
        })
      }}>
        <h2 id="rename-title">重命名机器</h2>
        <p>Hub ID　<strong>{machine.id}</strong></p>
        <p>所有授权用户都能看到新名称。主机名、机器连接和权限保持不变。</p>
        <label htmlFor="machine-name">显示名称</label>
        <Input id="machine-name" value={name} maxLength={40} placeholder="prod-router-01"
          autoComplete="off" spellCheck={false} disabled={rename.isPending} aria-invalid={invalid}
          aria-describedby="machine-name-rule" onChange={(event) => {
            if (rename.isError) rename.reset()
            setName(event.target.value)
          }} />
        <p id="machine-name-rule">环境-角色-序号，例如 prod-router-01。前两段以小写字母开头，可含数字，序号为 01 至 99。</p>
        {changed && !rename.isPending && <p role="alert">名称已更新，请关闭后重新编辑。</p>}
        {invalid && <p role="alert">请输入符合规则的机器名称。</p>}
        {rename.error && <p role="alert">{rename.error.message}</p>}
        <footer>
          <Button type="button" variant="outline" disabled={rename.isPending} onClick={() => dialog.current?.close()}>取消</Button>
          <Button type="submit" disabled={!canSave}>{rename.isPending ? '保存中…' : '保存名称'}</Button>
        </footer>
      </form>
    </dialog>
  </>
}
