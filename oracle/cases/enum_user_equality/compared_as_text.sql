select l, case when l = 'hi'::text then jsonb_build_object('l', l) else jsonb_build_object('l', l, 'n', 1) end as built from shouts where l = 'HI'::text
