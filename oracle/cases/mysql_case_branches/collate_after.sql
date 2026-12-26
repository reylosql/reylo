select case status when 'draft' then now() when 'x' collate utf8mb4_bin then now() else paid_at end as at from loose
