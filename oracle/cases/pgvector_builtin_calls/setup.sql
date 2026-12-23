-- pgvector casts a vector to real[] implicitly, by a function of its own.
create extension vector;
create table items (
  id int primary key,
  name text not null,
  score real not null,
  embedding vector(3)
);
