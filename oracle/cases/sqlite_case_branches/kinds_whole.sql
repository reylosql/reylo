select case when status <> 'void' then json_object('status', status) end as some, case when status <> 'void' then status end as plain from invoices
