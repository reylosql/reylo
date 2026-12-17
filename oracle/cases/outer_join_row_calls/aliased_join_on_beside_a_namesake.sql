select p.format from payments p cross join (orders o join payments p on p.format is not null) as j
