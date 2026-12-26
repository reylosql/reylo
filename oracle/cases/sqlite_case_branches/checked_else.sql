select case when status <> 'paid' then json_object('due', due_on) else json_object('at', paid_at) end as built, case when status in ('open', 'void') then due_on else paid_at end as at from invoices
