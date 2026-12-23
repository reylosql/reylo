-- A partial unique index is a key of the rows its WHERE keeps: a statement whose own tests imply it
-- of the table's rows, and pin its columns, returns one row at most. Three members share a tenant
-- and an email here, two of them deleted, so a statement that drops the index's WHERE returns all
-- three.
create table members (id integer primary key, tenant integer not null, email text not null, code text, status text, active integer, deleted_at integer, notes text);
create unique index members_live on members (tenant, email) where deleted_at is null;
create unique index members_code on members (code) where code is not null;
create index members_tenant on members (tenant) where deleted_at is null;
create unique index members_owner on members (tenant) where status = 'owner' or status = 'admin';
create unique index members_active on members (email) where status = 'active' and active = 1;
create unique index members_lowered on members (tenant, notes) where lower(status) = 'x';
create table teams (id integer primary key, tenant integer not null);
create table handles (id integer primary key, handle text collate nocase not null, alias text not null, deleted_at integer);
create unique index handles_binary on handles (handle collate binary) where deleted_at is null;
create unique index handles_nocase on handles (alias collate nocase) where deleted_at is null;
create table grants (tenant integer not null, member integer not null, scope text not null, revoked integer, primary key (tenant, member, scope)) without rowid;
create unique index grants_live on grants (tenant, member) where revoked is null;
create table badges (id integer primary key, tenant integer not null, code text);
create unique index badges_coded on badges (tenant) where code is not null;
create table levels (id integer primary key, tenant integer not null, kind text, rank integer, archived integer);
create unique index levels_kept on levels (tenant) where not archived;
create unique index levels_ranked on levels (tenant, kind) where rank > 2;
create unique index levels_flagged on levels (kind) where archived = true;
create unique index levels_present on levels (rank) where kind <> 'gone';
create table plans (id integer primary key, tier text collate nocase not null, active integer, seats integer);
create unique index plans_active on plans (tier) where active;
create unique index plans_top on plans (seats) where tier = 'top';
create view live_members as select * from members where deleted_at is null;
insert into members values (1, 1, 'x', 'c1', 'owner', 1, null, 'a'), (2, 1, 'x', null, 'member', 1, 1, 'b'), (3, 1, 'x', null, 'member', 0, 2, 'c'), (4, 1, 'y', null, 'active', 1, null, 'x'), (5, 1, 'y', null, 'active', 0, 3, 'x'), (6, 2, 'x', null, 'active', 1, 4, 'd');
insert into teams values (1, 1), (2, 2);
insert into handles values (1, 'x', 'y', null), (2, 'X', 'z', null), (3, 'x', 'Y', 1);
insert into grants values (1, 1, 'read', null), (1, 1, 'write', 1), (1, 1, 'admin', 2);
insert into badges values (1, 1, 'a'), (2, 1, null), (3, 1, null);
insert into plans values (1, 'top', 1, 5), (2, 'TOP', 0, 6), (3, 'low', 0, 5), (4, 'Top', null, 7), (5, 'low', 2, 6);
insert into levels values (1, 1, 'k', 3, 0), (2, 1, 'k', 1, 1), (3, 1, 'n', 0, 1), (4, 2, 'j', 5, 1), (5, 3, 'gone', 3, null), (6, 4, 'gone', 3, null);
