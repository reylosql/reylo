select array(select p.d from other e where p.d = 'k' having true) as xs from docs p
