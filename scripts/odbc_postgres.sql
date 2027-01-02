-- Run once in an empty, disposable PostgreSQL database.
create sequence cx_odbc_execution;
select nextval('cx_odbc_execution');

create table cx_odbc_test (
    id integer primary key,
    flag integer not null,
    name varchar(32) not null
);

insert into cx_odbc_test (id, flag, name)
values
    (1, 1, 'alpha'),
    (2, 0, 'beta');

create table cx_odbc_edge (
    id integer primary key,
    amount numeric(18, 4) not null,
    created_at timestamp not null,
    event_time time not null,
    payload bytea not null,
    wide_text varchar(64) not null,
    nullable_text varchar(64)
);

insert into cx_odbc_edge (
    id,
    amount,
    created_at,
    event_time,
    payload,
    wide_text,
    nullable_text
)
values
    (
        1,
        123.4567,
        timestamp '2024-01-01 12:34:56.123456',
        time '13:14:15.123456',
        decode('000102ff', 'hex'),
        'Grüße 東京',
        null
    ),
    (
        2,
        -9.0001,
        timestamp '2024-01-02 00:00:00.000001',
        time '00:00:01.000001',
        decode('68656c6c6f', 'hex'),
        'plain',
        'present'
    );
