insert into users :user::row(name varchar(100) not null, email varchar(255) not null, role? enum('admin', 'member') not null)
on duplicate key update name = values(name)
