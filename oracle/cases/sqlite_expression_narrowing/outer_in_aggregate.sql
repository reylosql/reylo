select (select lower(d.a) || count(*) from other e where lower(d.a) = 'k') as x from docs d
