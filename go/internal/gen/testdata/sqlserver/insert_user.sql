insert into users (email, name, bio, balance, seen_at)
output inserted.id, inserted.uid
values (:email, :name, :bio, :balance, :seen_at)
