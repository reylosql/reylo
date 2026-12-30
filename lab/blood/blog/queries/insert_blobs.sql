insert into blobs :blobs::rows(id bigint not null, raw bytea not null, tags text[] not null, price numeric(10, 2), at timestamptz not null, meta jsonb not null)
