select case when paid_at is not null then json_array(paid_at, note) end as pair, case when paid_at is not null then coalesce(json_object('at', paid_at), json_object()) end as at from invoices
