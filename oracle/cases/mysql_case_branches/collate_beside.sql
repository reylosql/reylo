select case status when 'paid' then paid_at when 'x' collate utf8mb4_0900_ai_ci then now() else now() end as at from exact
