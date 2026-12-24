select id from members where tenant = 1 and email = N'x' and (deleted_at is null or tier is null)
