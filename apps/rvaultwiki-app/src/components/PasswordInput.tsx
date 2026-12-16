import { forwardRef, useEffect, useRef, useState, type InputHTMLAttributes } from "react";

type Props = Omit<InputHTMLAttributes<HTMLInputElement>, "type"> & {
  /**
   * Change this value to hide the password again (e.g. the selected vault path,
   * or a counter bumped when the form is reset). Unmounting also resets it.
   */
  resetKey?: unknown;
};

/**
 * A master-password field with a dedicated Show / Hide button beside it.
 * The button sits outside the <input> in a flex row, so long passwords never
 * run underneath it. Visibility always starts hidden.
 */
export const PasswordInput = forwardRef<HTMLInputElement, Props>(function PasswordInput({ resetKey, className, ...rest }, ref) {
  const [show, setShow] = useState(false);
  const first = useRef(true);
  useEffect(() => {
    if (first.current) {
      first.current = false;
      return;
    }
    setShow(false);
  }, [resetKey]);
  return (
    <div className="pw-toggle-row">
      {/* Shown as plain text, a password must still never be spell-checked or autocorrected. */}
      <input
        spellCheck={false}
        autoCorrect="off"
        autoCapitalize="off"
        {...rest}
        ref={ref}
        className={className}
        type={show ? "text" : "password"}
      />
      <button
        type="button"
        className="pw-toggle"
        onMouseDown={(e) => e.preventDefault()}
        onClick={() => setShow((s) => !s)}
        aria-pressed={show}
        aria-label={show ? "Hide password" : "Show password"}
        disabled={rest.disabled}
      >
        {show ? "Hide" : "Show"}
      </button>
    </div>
  );
});
