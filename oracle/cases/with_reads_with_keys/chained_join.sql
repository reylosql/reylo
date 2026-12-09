with x as (select id, owner_id from chats where id = :id::uuid), e as (select x.id from x join owners o on o.id = x.owner_id) select id from e
