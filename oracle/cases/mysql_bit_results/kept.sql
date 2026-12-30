select nullif(mask, 3) as n, (select g.mask from flags g where g.id = flags.id) as s, mask, row_number() over (order by id) as r from flags
