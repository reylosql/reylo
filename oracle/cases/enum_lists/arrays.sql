select states, case when 'open' = any(states) then jsonb_build_object('states', states) end as built, s as state from invoices, unnest(states) s where s = 'open'
