select o.id from (select 5 as id) r left join rooms o on o.id = r.id where not o.light
