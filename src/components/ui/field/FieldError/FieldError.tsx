import { children, omit, Show } from "solid-js";
import { clsx } from "~/utils";
import type { FieldErrorProps } from "./FieldError.types";

export const FieldError = (props: FieldErrorProps) => {
  const others = omit(props, "errors", "class", "children");

  const resolved = children(() => {
    if (props.children) return props.children;

    if (!props.errors?.length) return null;

    const uniqueErrors = [
      ...new Map(props.errors.map((error) => [error?.message, error])).values(),
    ];

    if (uniqueErrors?.length === 1) {
      return uniqueErrors[0]?.message;
    }

    return (
      <ul class="ml-4 flex list-disc flex-col gap-1">
        {uniqueErrors.map(
          (error) => error?.message && <li>{error.message}</li>,
        )}
      </ul>
    );
  });

  return (
    <Show when={resolved()}>
      <div
        role="alert"
        data-slot="field-error"
        class={clsx("text-sm font-normal text-destructive", props.class)}
        {...others}
      >
        {resolved()}
      </div>
    </Show>
  );
};
