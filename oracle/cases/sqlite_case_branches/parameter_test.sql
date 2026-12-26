select case when status = :status then json_object('status', status, 'at', paid_at) end as at, case when paid_at > :since then paid_at else 'none' end as late from invoices
