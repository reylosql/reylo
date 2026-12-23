update members set tier = 'none' output inserted.id where tenant = 1 and email = N'x' and deleted_at is null
