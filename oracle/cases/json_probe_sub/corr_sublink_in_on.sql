select (select jsonb_build_object('x', p.d, 'n', count(*)) from other e join other f on f.a = (select p.d)) as j from docs p
