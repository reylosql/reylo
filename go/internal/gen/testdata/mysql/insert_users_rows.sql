insert into users :users::rows(email varchar(255) not null, name varchar(100) not null, bio text, avatar blob, tags set('a', 'b', 'c'), role enum('admin', 'member') not null)
