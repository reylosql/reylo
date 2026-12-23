select id from (select * from members) where tenant = 1 and email = 'x' and deleted_at is null
