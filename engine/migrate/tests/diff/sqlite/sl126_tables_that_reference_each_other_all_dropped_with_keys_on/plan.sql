-- loses data: departments
-- loses data: organizations
-- loses data: users
drop trigger users_ad;
-- a table dropped after these still references one: their keys wait for the commit
pragma defer_foreign_keys = on;
drop table departments;
drop table users;
drop table organizations;
