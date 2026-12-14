import { Box, Button, Tooltip } from '@mui/material'
import { hostButtonSx } from '../components/hostUiStyles'

interface AppRegistrationSaveButtonProps {
  hasUnsavedChanges: boolean
  saving: boolean
  onSave: () => void
}

export default function AppRegistrationSaveButton({
  hasUnsavedChanges,
  saving,
  onSave,
}: AppRegistrationSaveButtonProps) {
  const button = (
    <Box sx={{ position: 'relative', display: 'inline-flex', flexShrink: 0 }}>
      <Button
        data-testid="app-registration-save-btn"
        data-unsaved-changes={hasUnsavedChanges ? 'true' : 'false'}
        onClick={onSave}
        variant="contained"
        size="small"
        sx={hostButtonSx}
        disabled={saving}
      >
        {saving ? '保存中…' : '保存'}
      </Button>
      {hasUnsavedChanges ? (
        <Box
          component="span"
          role="status"
          aria-label="有未保存的修改"
          data-testid="app-registration-unsaved-dot"
          sx={{
            position: 'absolute',
            top: -2,
            right: -2,
            width: 9,
            height: 9,
            borderRadius: '50%',
            bgcolor: '#f59e0b',
            boxShadow: theme => `0 0 0 2px ${theme.palette.background.paper}`,
            pointerEvents: 'none',
          }}
        />
      ) : null}
    </Box>
  )

  if (!hasUnsavedChanges) return button
  return (
    <Tooltip title="有未保存的修改，点击保存后生效" placement="bottom" arrow>
      {button}
    </Tooltip>
  )
}
