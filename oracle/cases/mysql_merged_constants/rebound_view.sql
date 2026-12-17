select u.id, v.x from users u left join rebound v on v.user_id = u.id + 100 where v.x is not null
