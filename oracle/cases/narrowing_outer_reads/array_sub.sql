select array(select lower(p.a) || count(*) from other e where lower(p.a) = 'k') as x from docs p
