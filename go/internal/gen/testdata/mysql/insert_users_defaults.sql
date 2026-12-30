insert into users :users::rows(email varchar(255) not null, name varchar(100) not null, bio text, role? enum('admin', 'member') not null, active? boolean not null, balance? decimal(12, 2) not null)
