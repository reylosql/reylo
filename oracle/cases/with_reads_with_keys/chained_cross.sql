with x as (select id from chats where id = :id::uuid), e as (select x.id from x, chats c) select id from e
