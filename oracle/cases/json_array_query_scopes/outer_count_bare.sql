select o.id, (select count(json_array(select id from items where id = o.id)) from holdings where owner_id = o.id limit 1) as n from owners o group by o.id
