select (select jsonb_build_object('y', (select jsonb_build_object('x', p.d) from other g join other h on h.a = p.d limit 1), 'n', count(*)) from other e join other f on f.a = p.d) as j from docs p
