-- MySQL's spatial columns: each shape, with and without the SRID attribute, which MySQL holds every
-- value of the column to. The prepare describes each as any geometry; the column's definition
-- gives its shape and SRID.
create table places (
  id int primary key,
  loc point not null srid 4326,
  route linestring srid 3857,
  area polygon,
  shape geometry srid 4326,
  anything geometry,
  stops multipoint srid 4326,
  paths multilinestring srid 3857,
  regions multipolygon,
  collected geomcollection srid 0
);
-- A view of a column clones its definition, and one of an expression lists the shape the expression
-- declares, which its values need not have: ST_MakeEnvelope declares a polygon, and returns a point
-- where its corners meet.
create table corners (id int primary key, a point not null srid 0, b point not null srid 0);
create view located as select id, loc from places;
create view boxes as select id, st_makeenvelope(a, b) as box from corners;
-- A view whose column takes another column's name is read by its definition, and one over it by both.
create view swapped as select id, anything as loc, loc as anything, route as way from places;
create view over_swapped as select id, loc as thing, anything as spot, way from swapped;
