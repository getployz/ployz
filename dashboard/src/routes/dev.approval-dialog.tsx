import { createFileRoute } from '@tanstack/react-router'

export const Route = createFileRoute('/dev/approval-dialog')({
  component: RouteComponent,
})

function RouteComponent() {
  return <div>Hello "/dev/approval-dialog"!</div>
}
