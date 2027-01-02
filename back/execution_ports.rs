//! Static, single-provider execution contracts. The requesting domain lists
//! only the operations it uses. Composition selects a provider per contract.
//! Forward borrowed transactions directly, without boxing or a global registry.
macro_rules! execution_port {
    (
        types { $($(#[$ta:meta])* type $ty:ident $(<$lt:lifetime>)?;)* }
        constants { $($(#[$ca:meta])* const $constant:ident: $ct:ty;)* }
        sync { $($(#[$sa:meta])* fn $sync:ident $(<$sl:lifetime>)? ($($sp:ident: $st:ty),* $(,)?) $(-> $sr:ty)?;)* }
        async { $($(#[$aa:meta])* async fn $call:ident $(<$al:lifetime>)? ($($arg:ident: $argty:ty),* $(,)?) -> $ret:ty;)* }
    ) => {
        pub(crate) struct Endpoint;
        pub(crate) trait Contract: 'static {
            $($(#[$ta])* type $ty $(<$lt>)?;)*
            $($(#[$ca])* const $constant: $ct;)*
            $($(#[$sa])* fn $sync $(<$sl>)? ($($sp: $st),*) $(-> $sr)?;)*
            $($(#[$aa])* async fn $call $(<$al>)? ($($arg: $argty),*) -> $ret;)*
        }

        $($(#[$ta])* pub(crate) type $ty $(<$lt>)? = <Endpoint as Contract>::$ty $(<$lt>)?;)*
        $($(#[$ca])* pub(crate) const $constant: $ct = Endpoint::$constant;)*
        $($(#[$sa])* pub(crate) fn $sync $(<$sl>)? ($($sp: $st),*) $(-> $sr)? {
            Endpoint::$sync($($sp),*)
        })*
        $($(#[$aa])* pub(crate) fn $call $(<$al>)? ($($arg: $argty),*) -> impl Future<Output = $ret> {
            Endpoint::$call($($arg),*)
        })*

        // Expanded only in server composition, where both sides are visible.
        macro_rules! connect {
            ($consumer:path, $provider:path) => {
                const _: () = {
                    use $consumer as consumer;
                    use consumer::*;
                    use $provider as provider;
                    impl Contract for Endpoint {
                        $($(#[$ta])* type $ty $(<$lt>)? = provider::$ty $(<$lt>)?;)*
                        $($(#[$ca])* const $constant: $ct = provider::$constant;)*
                        $($(#[$sa])* fn $sync $(<$sl>)? ($($sp: $st),*) $(-> $sr)? {
                            provider::$sync($($sp),*)
                        })*
                        $($(#[$aa])* fn $call $(<$al>)? ($($arg: $argty),*) -> impl Future<Output = $ret> {
                            provider::$call($($arg),*)
                        })*
                    }
                };
            };
        }
        pub(crate) use connect;
    };
}
pub(crate) use execution_port;
