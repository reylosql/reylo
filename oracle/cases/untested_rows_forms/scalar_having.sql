select (select p.d from other e where p.d = 'k' having true) as x from docs p
