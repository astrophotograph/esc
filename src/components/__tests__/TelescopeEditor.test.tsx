import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { cleanup, fireEvent, render, screen } from '@testing-library/react'
import { TelescopeEditor } from '../TelescopeEditor'
import { useTelescopeStore } from '../../stores/telescopeStore'

const telescopes = () => useTelescopeStore.getState().telescopes

function addByHand(host: string, { remote }: { remote: boolean }) {
  fireEvent.click(screen.getByRole('button', { name: /add telescope/i }))
  fireEvent.change(screen.getByPlaceholderText('192.168.1.100'), { target: { value: host } })
  const box = screen.getByLabelText(/remote telescope/i) as HTMLInputElement
  if (box.checked !== remote) fireEvent.click(box)
  const add = screen.getAllByRole('button', { name: /add telescope/i })
  fireEvent.click(add[add.length - 1])
}

describe('TelescopeEditor: remote telescopes', () => {
  beforeEach(() => {
    useTelescopeStore.setState({ telescopes: [], sections: [], currentTelescopeId: null } as never)
  })
  afterEach(cleanup)

  it('marks a telescope added by hand remote unless that is unticked', () => {
    render(<TelescopeEditor />)
    fireEvent.click(screen.getByRole('button', { name: /add telescope/i }))
    expect((screen.getByLabelText(/remote telescope/i) as HTMLInputElement).checked).toBe(true)
    fireEvent.click(screen.getByRole('button', { name: /cancel/i }))

    addByHand('10.0.0.5', { remote: true })
    addByHand('10.0.0.6', { remote: false })

    expect(telescopes().map((t) => [t.host, t.remote])).toEqual([
      ['10.0.0.5', true],
      ['10.0.0.6', false],
    ])
  })

  it('changes the mark from the list, but not while the telescope is connected', () => {
    useTelescopeStore.setState({
      telescopes: [
        {
          id: 'a',
          name: 'far',
          host: '10.0.0.5',
          port: 4700,
          status: 'disconnected',
          remote: true,
        },
        {
          id: 'b',
          name: 'linked',
          host: '10.0.0.6',
          port: 4700,
          status: 'connected',
          remote: true,
        },
      ],
    } as never)
    render(<TelescopeEditor />)

    const far = screen.getByLabelText('Remote: far') as HTMLInputElement
    expect(far.checked).toBe(true)
    fireEvent.click(far)
    expect(telescopes().find((t) => t.id === 'a')?.remote).toBe(false)

    expect((screen.getByLabelText('Remote: linked') as HTMLInputElement).disabled).toBe(true)
  })
})
