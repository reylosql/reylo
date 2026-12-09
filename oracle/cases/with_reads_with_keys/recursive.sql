with recursive x as (select id from chats where id = :id::uuid union all select x.id from x where false), e as (select id from x) select id from e
