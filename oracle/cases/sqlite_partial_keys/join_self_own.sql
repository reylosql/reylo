select a.id, b.id as other from members a join members b on b.tenant = a.tenant and b.email = a.email where a.id = 1 and b.deleted_at is null
