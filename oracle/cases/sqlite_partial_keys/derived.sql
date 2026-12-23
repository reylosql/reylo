select id from (select * from members where deleted_at is null) where tenant = 1 and email = 'x'
