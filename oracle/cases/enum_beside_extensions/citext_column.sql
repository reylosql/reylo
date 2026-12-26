select listed, case listed when 'paid' then jsonb_build_object('listed', listed) when 'open' then jsonb_build_object('listed', listed, 'n', 1) end as built from loose where listed = 'paid'
