with o as (update owners set name = :name::text where id = :id::uuid returning id) select x.id from (select id from o) x
