select case status when 'draft' then now() when was then now() else paid_at end as at, case was when status then was else 'none' end as was from loose
