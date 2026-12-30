select max(f.mask) as most, min(f.enabled) as least, json_object('most', max(f.mask), 'least', min(f.enabled)) as o from (select n, enabled, mask from flags) f group by f.n
