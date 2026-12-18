select lower(p.format) as f from payments p cross join (orders o join payments p on lower(p.format) is not null) as j
