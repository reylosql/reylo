with o as (insert into owners (id, name) values (:id::uuid, :name::text) returning id) select x.id from (select id from o) x
