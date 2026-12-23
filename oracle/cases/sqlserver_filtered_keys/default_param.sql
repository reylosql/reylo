select id from members where tenant = 1 and is_default = :flag and deleted_at is null
