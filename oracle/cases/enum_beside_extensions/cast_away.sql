select l, case when l = 'Hi' then jsonb_build_object('l', l) else jsonb_build_object('l', l, 'n', 1) end as built from shouts where l = 'Hi'
