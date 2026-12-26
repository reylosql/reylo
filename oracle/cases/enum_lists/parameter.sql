select es, case when es = $1 then jsonb_build_object('kind', es) else jsonb_build_object('kind', es, 'n', 1) end as built from invoices where es = $1
