select id, title from posts where user_id = :user_id and title like :pattern union all select id, name from users where id = :user_id
