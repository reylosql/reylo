select id from members where tenant = :tenant and email = :email and deleted_at is null
