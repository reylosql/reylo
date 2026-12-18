select o.id, (select count(json_array(select x.id from items x where x.id = o.id)) from holdings x where x.owner_id = o.id limit 1) as n from owners o group by o.id
