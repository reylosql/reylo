select o.id, (select count(json_array(select o.name from (items o join items v on o.id = v.id) j)) from holdings x where x.owner_id = o.id limit 1) as n from owners o group by o.id
