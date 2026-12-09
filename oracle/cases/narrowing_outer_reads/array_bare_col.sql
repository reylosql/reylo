select array(select p.a || count(*) from other e where p.a = 'k') as x from docs p
