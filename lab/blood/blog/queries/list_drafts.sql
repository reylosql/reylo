select p.id, p.status, u.role from posts p join users u on u.id = p.user_id where p.status = 'draft' and u.role = 'member' and u.role = :role
