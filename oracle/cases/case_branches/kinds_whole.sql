select case when status <> 'void' then jsonb_build_object('status', status) end as some, case when status <> 'void' then status end as plain from invoices
