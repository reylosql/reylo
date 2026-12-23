update members set deleted_at = null where tenant = 1 and email = 'z' and deleted_at is null returning id
