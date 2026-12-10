select (select jsonb_build_object('x', p.d, 'n', count(*)) from other e where p.d = 'k') as j from docs p
