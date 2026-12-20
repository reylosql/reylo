select o.id, (select count(json_array(select z.n from items x, (select o.name as n) z)) from holdings x where x.owner_id = o.id limit 1) as n from owners o group by o.id
