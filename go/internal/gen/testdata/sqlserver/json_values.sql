select (select u.balance, u.wallet, u.score, u.avatar, u.seen_at from users u where u.id = :id for json path) as doc
