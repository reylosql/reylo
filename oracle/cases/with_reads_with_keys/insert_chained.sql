with i as (insert into owners (id, name) values (:id::uuid, 'n') returning id), e as (select i.id from i) select id from e
