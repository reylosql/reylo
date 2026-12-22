create table users (address text not null, constraint users_email_not_null check (address <> ''));
