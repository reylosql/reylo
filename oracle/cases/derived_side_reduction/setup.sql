-- A strict WHERE on a column of an outer-joined subquery rejects its NULL-extended rows, as it does a table's.
create table workspaces (id int primary key);
create table wb (id int primary key, workspace_id int not null, template_version_id uuid not null, transition text not null, build_number int not null);
