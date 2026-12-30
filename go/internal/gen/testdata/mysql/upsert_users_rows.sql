insert into users :users::rows(email varchar(255) not null, name varchar(100) not null, avatar blob) as n
on duplicate key update avatar = n.avatar
