select es, case es::text when 'open' then jsonb_build_object('kind', es) else jsonb_build_object('kind', es, 'at', paid_at) end as built from invoices where es::text <> 'void'
