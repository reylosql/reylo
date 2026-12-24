-- loses data: departments
-- loses data: organizations
-- loses data: users
drop trigger users_ad;
-- these tables reference each other: their keys wait for the commit
pragma defer_foreign_keys = on;
drop table departments;
drop table users;
drop table organizations;
