select array(select distinct on (count(*)) p.d from other e where p.d = 'k') as xs from docs p
