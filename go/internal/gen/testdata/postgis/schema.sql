create extension postgis;
create table places (
  id bigint primary key,
  name text not null,
  spot geometry(Point, 4326) not null,
  area geography(Polygon, 4326),
  stops geometry(Point, 4326)[] not null default '{}'
);
