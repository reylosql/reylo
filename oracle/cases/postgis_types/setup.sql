-- PostGIS's types, as Supabase and Neon ship them: geometry with and without a type and SRID,
-- geography, box2d and geometry[] columns. Inside a JSON document PostGIS writes a geometry as
-- GeoJSON, through its cast to JSON, and the other types as their text. An array of geometries
-- separates its elements with a colon, not a comma.
create extension postgis;
create table places (
  id int primary key,
  location geometry(Point, 4326) not null,
  shape geometry,
  area geography,
  bounds box2d,
  trail geometry[]
);
-- A curve or a polyhedral surface has no GeoJSON form, and PostGIS's cast to JSON fails on every row
-- that holds one: a document that would hold one is refused. Its lines or its text are written.
create table curves (
  id int primary key,
  arc geometry(CircularString) not null,
  solid geometry(PolyhedralSurfaceZ)
);
insert into curves values (1, 'CIRCULARSTRING(0 0,1 1,2 0)', 'POLYHEDRALSURFACE(((0 0 0,0 1 0,1 1 0,0 0 0)))');
